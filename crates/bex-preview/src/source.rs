//! Where bytes come from: memory, a file on disk, any backend, and adapters for decoders that want `Read + Seek`.
//!
//! | Source | For |
//! | --- | --- |
//! | [`FileSource`] | Files on disks and shares |
//! | [`BlockSource`] | Backends that read ranges over a network: S3. Through a shared [`BlockCache`] |
//! | [`SpoolSource`] | Backends that can only read from the start: a file inside an archive |
//! | [`FolderSource`] | Folders, which have no bytes |
//! | [`MemSource`] | Tests, and parts taken out of something else |
//!
//! The pipeline chooses with [`open`]. The `IStream` over any of them, for Windows' decoders, is in `win::stream`.

mod backend;
mod quiet;
mod window;

pub use backend::{BlockCache, BlockSource, FolderSource, SpoolSource, open};
pub(crate) use backend::{identity, root};
pub use window::WindowReader;

use std::{
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Relaxed, SeqCst},
            fence,
        },
    },
    time::{Duration, Instant, SystemTime},
};

use bex_core::path::LocalPath;
use bex_platform::{
    ZoneMark,
    give_way::{GivesWay, may_open, register},
};
use parking_lot::RwLock;

use self::quiet::{QUIET, Rests, watch};
use crate::{
    api::{ByteSource, Cancel, Reach},
    model::Cut,
    text,
};

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// The error for `Read`. `read_exact`, `read_to_end` and `io::copy` start over on `Interrupted`, for ever once a request
/// is cancelled, so it must not come out of a reader.
fn for_read(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::Interrupted => bex_core::Error::cancelled().into(),
        _ => error,
    }
}

/// The error of a file whose content is not on this computer, when nobody asked for it to be downloaded. `Fail::from`
/// makes [`Fail::Blocked`](crate::Fail::Blocked)`("placeholder")` of it.
#[derive(Debug)]
pub(crate) struct NotHere;

impl std::fmt::Display for NotHere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the content is not on this computer")
    }
}

impl std::error::Error for NotHere {}

/// Bytes in memory. For tests, and for entries taken out of an archive.
#[derive(Clone)]
pub struct MemSource {
    bytes: Arc<[u8]>,
    cut: Option<Cut>,
}

impl MemSource {
    /// A source of these bytes.
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            bytes: bytes.into(),
            cut: None,
        }
    }

    /// The first bytes of a text that goes on. The piece of a line at their end is left out if it is short.
    pub(crate) fn first_part(mut bytes: Vec<u8>) -> Self {
        let lines = text::after_last_line(&bytes);
        // 64 KB of 4 MB. Otherwise it is much of what there is to see.
        let cut = if bytes.len() - lines <= bytes.len() / 64 {
            bytes.truncate(lines);
            Cut::AfterLine
        } else {
            bytes.truncate(text::whole_letters(&bytes));
            Cut::InLine
        };
        Self::new(bytes).with_cut(Some(cut))
    }

    /// What could be read of a text before an error.
    pub(crate) fn readable_part(mut bytes: Vec<u8>) -> Self {
        bytes.truncate(text::whole_letters(&bytes));
        Self::new(bytes).with_cut(Some(Cut::Unreadable))
    }

    /// The same bytes, as a text that ends too early.
    pub(crate) fn with_cut(self, cut: Option<Cut>) -> Self {
        Self { cut, ..self }
    }
}

impl ByteSource for MemSource {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn cut(&self) -> Option<Cut> {
        self.cut
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        let start = usize::try_from(offset).map_or(self.bytes.len(), |o| o.min(self.bytes.len()));
        let n = buf.len().min(self.bytes.len() - start);
        buf[..n].copy_from_slice(&self.bytes[start..start + n]);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Local
    }

    fn held_bytes(&self) -> usize {
        self.bytes.len()
    }
}

/// A file on a disk or share, read at offsets from any thread without a shared position.
///
/// [`open`](Self::open) is for a file that may be read whatever happens. [`open_unasked`](Self::open_unasked) never
/// makes a cloud provider download anything. The length is the one at opening.
///
/// After [`release`](ByteSource::release) the next read opens the file again. If it is not the same file by then, by
/// size and time, reading fails with `NotFound` rather than mixing two versions.
///
/// It closes the file by itself when nothing has been read for three seconds: an idle Bex is in nobody's way.
///
/// It also closes the file when Bex itself wants to change it: see [`bex_platform::give_way`]. Nothing is mapped into
/// memory, so a file that somebody else cuts short only ends earlier.
pub struct FileSource {
    file: Arc<OpenFile>,
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    reach: Reach,
    /// Whether it may be downloaded.
    asked: bool,
    outdated: AtomicBool,
}

struct OpenFile {
    slot: RwLock<Slot>,
    last_read: LastRead,
    let_go: LetGo,
}

/// That a file is to be closed, for whoever is reading it. Waiting for the end of that read would be waiting for the
/// server, and a server that doesn't answer keeps a read for a minute.
#[derive(Default)]
struct LetGo(AtomicBool);

impl LetGo {
    /// Before trying the lock.
    fn ask(&self) {
        self.0.store(true, SeqCst);
        // With the one in `asked`: either the lock is free by now, or the reader that had it sees this.
        fence(SeqCst);
    }

    /// After letting go of the lock.
    fn asked(&self) -> bool {
        fence(SeqCst);
        self.0.load(SeqCst)
    }

    /// With the lock.
    fn done(&self) {
        self.0.store(false, SeqCst);
    }
}

impl OpenFile {
    /// Closes the file if somebody asked for that and nobody is reading. Whoever still reads comes here after it.
    fn close_if_asked(&self) {
        while self.let_go.asked() {
            let Some(mut slot) = self.slot.try_write() else {
                return;
            };
            self.let_go.done();
            let file = slot.file.take();
            drop(slot);
            drop(file); // after the lock: closing a file on a share can take a while
        }
    }
}

struct Slot {
    file: Option<File>,
    /// Whether [`quiet`] will ask it to [`rest`](Rests::rest).
    watched: bool,
}

/// When something was last read, for many readers at once.
struct LastRead(AtomicU64);

impl LastRead {
    fn now() -> Self {
        let last = Self(AtomicU64::new(0));
        last.touch();
        last
    }

    /// What the moments are counted from.
    fn start() -> Instant {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        *START
    }

    fn touch(&self) {
        let now = Self::start().elapsed().as_millis() as u64;
        self.0.fetch_max(now, Relaxed);
    }

    /// When it has been quiet for long enough.
    fn rests_at(&self) -> Instant {
        Self::start() + Duration::from_millis(self.0.load(Relaxed)) + QUIET
    }
}

impl GivesWay for OpenFile {
    fn give_way(&self, until: Instant) -> bool {
        let Some(mut slot) = self.slot.try_write_until(until) else {
            log::debug!("a preview is still reading its file");
            return false;
        };
        let file = slot.file.take();
        drop(slot);
        file.is_some()
    }
}

impl Rests for OpenFile {
    fn rest(&self, now: Instant) -> Option<Instant> {
        // Somebody is reading at this moment.
        let Some(mut slot) = self.slot.try_write() else {
            return Some(now + QUIET);
        };
        let at = self.last_read.rests_at();
        if slot.file.is_some() && at > now {
            return Some(at);
        }
        slot.watched = false;
        let file = slot.file.take();
        drop(slot); // before the file: closing one on a share can take a while
        if file.is_some() {
            log::debug!("a previewed file is closed until more of it is needed");
        }
        None
    }
}

/// Opens a file and looks at it. The standard library shares everything on Windows, so others can still rename, change
/// and delete it.
fn open_file(path: &Path, asked: bool) -> io::Result<(File, Metadata)> {
    let file = File::open(path)?;
    let about = file.metadata()?;
    #[cfg(windows)]
    if !asked {
        use std::os::windows::fs::MetadataExt;
        // The listing said that it is here, but that may be a while ago. Opening downloads nothing yet, reading would.
        if !bex_core::Attrs::from_windows(about.file_attributes(), 0).can_read_unasked() {
            return Err(io::Error::other(NotHere));
        }
    }
    #[cfg(not(windows))]
    let _ = asked;
    Ok((file, about))
}

impl FileSource {
    /// Opens `path` for reading, and downloads it if it is only in the cloud: the person has asked for that. `reach` is
    /// what the caller knows about where it is.
    pub fn open(path: impl Into<PathBuf>, reach: Reach) -> io::Result<Self> {
        Self::with(path.into(), reach, true)
    }

    /// The same for a file that nobody has asked for. If its content is only in the cloud, or has gone there by the
    /// time it is opened again, that is an error, and nothing is read.
    pub fn open_unasked(path: impl Into<PathBuf>, reach: Reach) -> io::Result<Self> {
        Self::with(path.into(), reach, false)
    }

    fn with(path: PathBuf, reach: Reach, asked: bool) -> io::Result<Self> {
        let _turn = may_open();
        let (file, about) = open_file(&path, asked)?;
        let file = Arc::new(OpenFile {
            slot: RwLock::new(Slot {
                file: Some(file),
                watched: true,
            }),
            last_read: LastRead::now(),
            let_go: LetGo::default(),
        });
        register(&file);
        watch(&file);
        Ok(Self {
            file,
            path,
            len: about.len(),
            modified: about.modified().ok(),
            reach,
            asked,
            outdated: AtomicBool::new(false),
        })
    }

    fn reopen(&self) -> io::Result<()> {
        let _turn = may_open(); // before the lock, which whoever has the turn waits for
        let mut slot = self.file.slot.write();
        if slot.file.is_none() {
            let (file, about) = open_file(&self.path, self.asked)?;
            if (about.len(), about.modified().ok()) != (self.len, self.modified) {
                self.outdated.store(true, Relaxed);
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the file has changed",
                ));
            }
            slot.file = Some(file);
            self.file.last_read.touch();
            if !std::mem::replace(&mut slot.watched, true) {
                watch(&self.file);
            }
        }
        Ok(())
    }
}

impl ByteSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn local_path(&self) -> Option<&Path> {
        Some(&self.path)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        loop {
            let slot = self.file.slot.read();
            if let Some(file) = &slot.file {
                let read = read_file_at(file, offset, buf);
                self.file.last_read.touch();
                drop(slot);
                self.file.close_if_asked();
                return read;
            }
            drop(slot);
            self.reopen()?;
        }
    }

    fn reach(&self) -> Reach {
        self.reach
    }

    fn release(&self) {
        self.file.let_go.ask();
        self.file.close_if_asked();
    }

    fn is_outdated(&self) -> bool {
        self.outdated.load(Relaxed)
    }
}

fn read_file_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        match file.seek_read(buf, offset) {
            // Windows reports reading at the end as an error; everyone else as zero bytes.
            Err(error) if error.raw_os_error() == Some(38) => Ok(0),
            other => other,
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_at(buf, offset)
    }
}

/// Whether a file carries the mark of the web: a browser or mail program saved it from the internet. Reads a tiny
/// stream beside the file, so call it on a worker. Always false where there are no such streams.
pub fn from_internet(path: &Path) -> bool {
    let mark = LocalPath::from_path(path).map(|path| ZoneMark::read(&path));
    matches!(mark, Some(Ok(Some(mark))) if mark.is_blocked())
}

/// A [`ByteSource`] as `Read + Seek`, for zip, spreadsheet and image decoders.
///
/// It does not buffer: use [`WindowReader`] for decoders that read byte by byte. Cancelling shows up as an error that
/// `Fail::from` turns into `Fail::Cancelled`.
pub struct SourceReader {
    source: Arc<dyn ByteSource>,
    position: u64,
    cancel: Cancel,
}

impl SourceReader {
    /// A reader at the start of `source` that stops when `cancel` is set.
    pub fn new(source: Arc<dyn ByteSource>, cancel: Cancel) -> Self {
        Self {
            source,
            position: 0,
            cancel,
        }
    }
}

impl Read for SourceReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self
            .source
            .read_at(self.position, buf, &self.cancel)
            .map_err(for_read)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for SourceReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match to {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.source.len(), delta),
        };
        self.position = base
            .checked_add_signed(delta)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// For tests that make files give way, which concerns those of every test.
#[cfg(test)]
pub(crate) static ALONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_seeks() {
        let source: Arc<dyn ByteSource> = Arc::new(MemSource::new(*b"0123456789"));
        let cancel = Cancel::new();
        assert_eq!(source.read_up_to(7, 100, &cancel).unwrap(), b"789");
        assert_eq!(source.read_up_to(50, 4, &cancel).unwrap(), b"");
        let mut four = [0; 4];
        source.read_exact_at(2, &mut four, &cancel).unwrap();
        assert_eq!(&four, b"2345");
        assert_eq!(
            source
                .read_exact_at(8, &mut four, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );

        let mut reader = SourceReader::new(source.clone(), cancel.clone());
        assert_eq!(reader.seek(SeekFrom::End(-3)).unwrap(), 7);
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "789");
        assert!(reader.seek(SeekFrom::Current(-11)).is_err());

        cancel.cancel();
        assert_eq!(
            source.read_up_to(0, 4, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        // The standard library would read again and again if this said `Interrupted`.
        reader.seek(SeekFrom::Start(0)).unwrap();
        let error = reader.read_to_end(&mut Vec::new()).unwrap_err();
        assert!(matches!(crate::Fail::from(error), crate::Fail::Cancelled));
    }

    #[test]
    fn file_source_reads_at_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let source = FileSource::open(&path, Reach::Local).unwrap();
        let cancel = Cancel::new();
        assert_eq!(source.len(), 6);
        assert_eq!(source.local_path(), Some(path.as_path()));
        assert_eq!(source.read_up_to(4, 10, &cancel).unwrap(), b"ef");
        assert_eq!(source.read_up_to(6, 10, &cancel).unwrap(), b"");

        // Released, it reads on when nothing changed and refuses when something did.
        source.release();
        assert_eq!(source.read_up_to(0, 2, &cancel).unwrap(), b"ab");
        source.release();
        assert!(!source.is_outdated());
        std::fs::write(&path, b"other").unwrap();
        assert!(source.read_up_to(0, 2, &cancel).is_err());
        assert!(source.is_outdated());
    }

    /// A read on a server that doesn't answer takes as long as Windows waits for it.
    #[test]
    fn letting_go_does_not_wait_for_a_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let source = Arc::new(FileSource::open(&path, Reach::Local).unwrap());
        let is_open = || source.file.slot.read().file.is_some();
        let reading = source.file.slot.read();
        let (done, is_done) = std::sync::mpsc::channel();
        let its = source.clone();
        std::thread::spawn(move || {
            its.release();
            let _ = done.send(());
        });
        assert!(is_done.recv_timeout(Duration::from_secs(5)).is_ok());
        assert!(reading.file.is_some());
        drop(reading);
        // Whoever was reading closes it.
        let read = || source.read_up_to(0, 6, &Cancel::new()).unwrap();
        assert_eq!(read(), b"abcdef");
        assert!(!is_open());
        // That was for once.
        assert_eq!(read(), b"abcdef");
        assert!(is_open());
    }

    #[test]
    fn file_source_rests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let source = FileSource::open(&path, Reach::Local).unwrap();
        let cancel = Cancel::new();
        let is_open = || source.file.slot.read().file.is_some();
        let read = || source.read_up_to(0, 6, &cancel);
        read().unwrap();
        let (now, ms) = (Instant::now(), Duration::from_millis);

        // Too early, and then only once more.
        let next = source.file.rest(now + QUIET / 2).unwrap();
        assert!(is_open());
        assert!(next <= now + QUIET && next + ms(2000) > now + QUIET);
        // In the middle of a read it stays, however long that takes.
        let reading = source.file.slot.read();
        assert!(source.file.rest(now + 10 * QUIET).is_some());
        drop(reading);
        assert!(is_open());
        // Quiet. Whoever reads on doesn't notice, and it rests again.
        for _ in 0..2 {
            assert!(source.file.rest(Instant::now() + QUIET).is_none());
            assert!(!is_open());
            assert_eq!(read().unwrap(), b"abcdef");
            assert!(is_open());
            assert!(source.file.slot.read().watched);
        }
        // Another one by then is not taken for this one.
        assert!(source.file.rest(Instant::now() + QUIET).is_none());
        std::fs::write(&path, b"another one").unwrap();
        assert!(read().is_err());
        assert!(source.is_outdated());
    }

    /// With the real clock and the thread.
    #[test]
    fn idle_files_are_closed_and_read_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let source = FileSource::open(&path, Reach::Local).unwrap();
        let cancel = Cancel::new();
        let is_open = || source.file.slot.read().file.is_some();
        for _ in 0..2 {
            // Somebody who reads now and then keeps it open.
            let end = Instant::now() + QUIET + QUIET / 3;
            while Instant::now() < end {
                assert_eq!(source.read_up_to(0, 6, &cancel).unwrap(), b"abcdef");
                std::thread::sleep(Duration::from_millis(100));
            }
            let quiet = Instant::now();
            while is_open() {
                assert!(quiet.elapsed() < 3 * QUIET);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(quiet.elapsed() > QUIET / 2, "{:?}", quiet.elapsed());
        }
    }

    #[test]
    fn file_source_gives_way() {
        let _alone = ALONE.lock();
        use bex_platform::give_way::give_way;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let source = FileSource::open(&path, Reach::Local).unwrap();
        let cancel = Cancel::new();
        give_way(|was_open| {
            assert!(was_open);
            assert!(source.file.slot.read().file.is_none());
        });
        // Nothing has changed, so it reads on.
        assert_eq!(source.read_up_to(4, 10, &cancel).unwrap(), b"ef");
        assert!(source.file.slot.read().file.is_some());

        // A reader in the middle of its work doesn't get in between.
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                while let Ok(read) = source.read_up_to(0, 6, &cancel) {
                    assert_eq!(read, b"abcdef");
                }
            });
            for _ in 0..50 {
                give_way(|_| {
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    assert!(source.file.slot.read().file.is_none());
                });
            }
            give_way(|_| std::fs::write(&path, b"another one").unwrap());
            reader.join().unwrap();
        });
        assert!(source.is_outdated());
    }
}
