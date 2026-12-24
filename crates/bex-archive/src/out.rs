//! Writing extracted files: quickly, only what was announced, and never over something that is there.

use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
};

use bex_core::{
    entry::{Attrs, Time},
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    path::LocalPath,
};
use parking_lot::Mutex;

use crate::{
    error::{damaged, from_decoder},
    names::numbered,
    problem::{Problems, Why},
    tree::Item,
    zone::Zone,
};

/// Files up to this size are unpacked in one piece.
pub(crate) const SMALL: u64 = 8 << 20;
/// How much of a larger file is unpacked at a time.
const PART: usize = 1 << 20;

/// Where the files of one extraction go. Shared by all its threads.
pub(crate) struct Out<'a> {
    ctl: &'a JobCtl,
    zone: Option<Zone>,
    /// Set when going on makes no sense for any thread.
    stopped: AtomicBool,
    fatal: Mutex<Option<Error>>,
    problems: Mutex<Problems>,
    files: AtomicU64,
    bytes: AtomicU64,
    /// Bytes that may be written before the disk is considered full.
    room: u64,
    /// Where nobody knows how much will come out, progress is how much went in.
    read: OnceLock<Arc<AtomicU64>>,
    /// How much of that is in the job's counters.
    reported: AtomicU64,
}

/// What the threads did together.
pub(crate) struct Written {
    pub problems: Problems,
    pub files: u64,
    pub bytes: u64,
}

impl<'a> Out<'a> {
    pub fn new(ctl: &'a JobCtl, zone: Option<Zone>, room: Option<u64>) -> Self {
        Self {
            ctl,
            zone,
            stopped: AtomicBool::new(false),
            fatal: Mutex::default(),
            problems: Mutex::default(),
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            room: room.unwrap_or(u64::MAX),
            read: OnceLock::new(),
            reported: AtomicU64::new(0),
        }
    }

    /// Call between files and between chunks. Waits while the job is paused.
    pub fn check(&self) -> Result<()> {
        self.ctl.checkpoint()?;
        if self.stopped.load(Relaxed) {
            // Nobody sees this one: the reason is in `fatal`.
            return Err(Error::cancelled());
        }
        Ok(())
    }

    pub fn ctl(&self) -> &'a JobCtl {
        self.ctl
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    /// Notes that a file didn't make it. An error that would hit all the others as well stops everything and comes
    /// back.
    pub fn failed(&self, path: impl FnOnce() -> String, error: Error) -> Result<()> {
        let hopeless = matches!(
            error.kind(),
            ErrorKind::Cancelled | ErrorKind::NoSpace | ErrorKind::Offline
        );
        if hopeless {
            return Err(self.stop(error));
        }
        // Not counted as done: "212 of 230 files" is about the ones that came out.
        self.problems.lock().add(path(), Why::Failed(error));
        Ok(())
    }

    /// Notes a link or a device, which Bex doesn't create.
    pub fn left_out(&self, path: String) {
        self.problems.lock().add(path, Why::Link);
    }

    /// Reports the bytes that were read from the archive as progress, and not the ones that are written.
    pub fn count_instead(&self, read: Arc<AtomicU64>) {
        let _ = self.read.set(read);
    }

    fn report_read(&self) {
        if let Some(read) = self.read.get() {
            let read = read.load(Relaxed);
            let before = self.reported.fetch_max(read, Relaxed);
            self.ctl.stats.add_bytes(read.saturating_sub(before));
        }
    }

    /// Stops all threads. The first reason counts, unless somebody cancelled.
    pub fn stop(&self, error: Error) -> Error {
        let mut fatal = self.fatal.lock();
        if !self.stopped.swap(true, Relaxed) {
            *fatal = Some(error.clone());
        }
        error
    }

    pub fn finish(self) -> Result<Written> {
        self.report_read();
        self.ctl.cancel_flag().check()?;
        if let Some(error) = self.fatal.into_inner() {
            return Err(error);
        }
        Ok(Written {
            problems: self.problems.into_inner(),
            files: self.files.into_inner(),
            bytes: self.bytes.into_inner(),
        })
    }

    fn count(&self, bytes: usize) -> Result<()> {
        match self.read.get() {
            Some(_) => self.report_read(),
            None => self.ctl.stats.add_bytes(bytes as u64),
        }
        let before = self.bytes.fetch_add(bytes as u64, Relaxed);
        if before + bytes as u64 > self.room {
            return Err(ErrorKind::NoSpace.into());
        }
        Ok(())
    }

    /// Writes a file that is in memory.
    pub fn small(&self, path: &Path, name: &str, item: &Item, data: &[u8]) -> Result<()> {
        self.count(data.len())?;
        let (path, mut file) = create(path, item.attrs, 0)?;
        let written = file.write_all(data).map_err(Error::from);
        self.close(&path, name, item, file, written)
    }

    /// Writes a file that is too large for the memory while it is being unpacked: this thread unpacks and another one
    /// writes. `size` is `None` if the archive doesn't say.
    pub fn large(
        &self,
        path: &Path,
        name: &str,
        item: &Item,
        size: Option<u64>,
        reader: &mut dyn Read,
    ) -> Result<()> {
        // Windows then writes behind us right away instead of filling its cache first: 620 MB in 0.3 s and not 0.6 s.
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        let (path, file) = create(path, item.attrs, FILE_FLAG_SEQUENTIAL_SCAN)?;
        let written = self.pump(&file, size, reader);
        self.close(&path, name, item, file, written)
    }

    fn pump(&self, file: &File, size: Option<u64>, reader: &mut dyn Read) -> Result<()> {
        if let Some(size) = size {
            if self.bytes().saturating_add(size) > self.room {
                return Err(ErrorKind::NoSpace.into());
            }
            // One look for free space instead of one per chunk. The data itself doesn't get written twice.
            file.set_len(size)?;
        }
        thread::scope(|scope| {
            let (full, to_write) = crossbeam_channel::bounded::<(Vec<u8>, usize)>(3);
            let (empty, reuse) = crossbeam_channel::unbounded::<Vec<u8>>();
            let writer = thread::Builder::new()
                .name("bex-fileop-write".into())
                .spawn_scoped(scope, move || -> Result<()> {
                    let mut file = file;
                    for (part, len) in to_write {
                        file.write_all(&part[..len])?;
                        self.count(len)?;
                        let _ = empty.send(part);
                    }
                    Ok(())
                })?;
            let mut total = 0;
            let read = loop {
                if let Err(e) = self.check() {
                    break Err(e);
                }
                let mut part = reuse.try_recv().unwrap_or_else(|_| vec![0; PART]);
                let len = match fill(reader, &mut part) {
                    Ok(len) => len,
                    Err(e) => break Err(e),
                };
                total += len as u64;
                if size.is_some_and(|size| total > size) {
                    break Err(damaged("it is larger than declared"));
                }
                // The writer hangs up when it fails.
                if len == 0 || full.send((part, len)).is_err() {
                    break Ok(());
                }
            };
            drop(full);
            let written = writer
                .join()
                .unwrap_or_else(|_| Err(damaged("writing failed")));
            written.and(read)?;
            if size.is_some_and(|size| total < size) {
                return Err(damaged("it ends too early"));
            }
            Ok(())
        })
    }

    /// Gives a file its mark, times and attributes. Deletes it if something went wrong with it.
    fn close(
        &self,
        path: &Path,
        name: &str,
        item: &Item,
        file: File,
        written: Result<()>,
    ) -> Result<()> {
        let done = written.and_then(|()| {
            if let Some(zone) = self.zone.as_ref().filter(|zone| zone.applies_to(name))
                && let Some(path) = LocalPath::from_path(path)
                && let Err(e) = zone.mark(&path)
            {
                // FAT and some shares have no streams. Explorer extracts there without a mark as well.
                log::debug!("no mark of the web for an extracted file: {e}");
            }
            // After the mark, which counts as a change of the file.
            if let Some(times) = times(item.stamp.time()) {
                file.set_times(times)?;
            }
            #[cfg(windows)]
            if item.attrs.contains(Attrs::READ_ONLY) {
                let mut permissions = file.metadata()?.permissions();
                permissions.set_readonly(true);
                file.set_permissions(permissions)?;
            }
            Ok(())
        });
        drop(file); // where Defender looks at it
        match done {
            Ok(()) => {
                self.files.fetch_add(1, Relaxed);
                self.ctl.stats.add_items(1);
                Ok(())
            }
            Err(e) => {
                if let Err(e) = fs::remove_file(path) {
                    log::warn!("a file that failed to extract could not be deleted: {e}");
                }
                Err(e)
            }
        }
    }
}

/// Reads until the buffer is full or the end.
fn fill(reader: &mut dyn Read, buffer: &mut [u8]) -> Result<usize> {
    let mut len = 0;
    while len < buffer.len() {
        match reader.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(from_decoder(e)),
        }
    }
    Ok(len)
}

/// Reads a whole file of a known size into `buffer`.
pub(crate) fn read_small(reader: &mut dyn Read, size: u64, buffer: &mut Vec<u8>) -> Result<()> {
    // One more, to notice a file that is larger than it should be.
    buffer.resize(size as usize + 1, 0);
    let len = fill(reader, buffer)?;
    buffer.truncate(len);
    match (len as u64).cmp(&size) {
        std::cmp::Ordering::Less => Err(damaged("it ends too early")),
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Greater => Err(damaged("it is larger than declared")),
    }
}

/// Creates a file, never opening one that is there. If the name is taken after all, because the disk compares names a
/// little differently than we do, it gets a number.
fn create(path: &Path, attrs: Attrs, flags: u32) -> Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let bits = attrs & (Attrs::HIDDEN | Attrs::SYSTEM);
        options.attributes(bits.bits()).custom_flags(flags);
    }
    #[cfg(not(windows))]
    let _ = (attrs, flags);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut path = path.to_path_buf();
    for number in 2..12 {
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                path.set_file_name(numbered(&name, number));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

fn times(modified: Time) -> Option<FileTimes> {
    Some(FileTimes::new().set_modified(modified.to_system_time()?))
}

/// Sets the time of a folder, after everything in it is done.
pub(crate) fn set_folder_time(path: &Path, modified: Time) -> io::Result<()> {
    let Some(times) = times(modified) else {
        return Ok(());
    };
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // without it, folders can't be opened
        options
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(path)?.set_times(times)
}
