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
mod window;

pub(crate) use backend::identity;
pub use backend::{BlockCache, BlockSource, FolderSource, SpoolSource, open};
pub use window::WindowReader;

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use parking_lot::RwLock;

use crate::api::{ByteSource, Cancel, Reach};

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

/// Bytes in memory. For tests, and for entries taken out of an archive.
#[derive(Clone)]
pub struct MemSource(Arc<[u8]>);

impl MemSource {
    /// A source of these bytes.
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self(bytes.into())
    }
}

impl ByteSource for MemSource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        let start = usize::try_from(offset).map_or(self.0.len(), |o| o.min(self.0.len()));
        let n = buf.len().min(self.0.len() - start);
        buf[..n].copy_from_slice(&self.0[start..start + n]);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Local
    }
}

/// A file on a disk or share, read at offsets from any thread without a shared position.
///
/// It opens the file as it is asked to: whoever creates one has already decided that this file may be read (a cloud
/// placeholder is not, unasked). The length is the one at opening.
///
/// After [`release`](ByteSource::release) the next read opens the file again. If it is not the same file by then, by
/// size and time, reading fails with `NotFound` rather than mixing two versions.
pub struct FileSource {
    file: RwLock<Option<File>>,
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    reach: Reach,
}

impl FileSource {
    /// Opens `path` for reading. `reach` is what the caller knows about where it is.
    pub fn open(path: impl Into<PathBuf>, reach: Reach) -> io::Result<Self> {
        let path = path.into();
        // The standard library shares everything on Windows, so others can still rename, change and delete the file.
        let file = File::open(&path)?;
        let about = file.metadata()?;
        Ok(Self {
            file: RwLock::new(Some(file)),
            path,
            len: about.len(),
            modified: about.modified().ok(),
            reach,
        })
    }

    fn reopen(&self) -> io::Result<()> {
        let mut slot = self.file.write();
        if slot.is_none() {
            let file = File::open(&self.path)?;
            let about = file.metadata()?;
            if (about.len(), about.modified().ok()) != (self.len, self.modified) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the file has changed",
                ));
            }
            *slot = Some(file);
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
            if let Some(file) = &*self.file.read() {
                return read_file_at(file, offset, buf);
            }
            self.reopen()?;
        }
    }

    fn reach(&self) -> Reach {
        self.reach
    }

    fn release(&self) {
        let file = self.file.write().take();
        drop(file); // after the lock: closing a file on a share can take a while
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
    if !cfg!(windows) {
        return false;
    }
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let mut text = Vec::new();
    let read = File::open(stream).and_then(|file| file.take(4096).read_to_end(&mut text));
    // Zones: 0 this computer, 1 intranet, 2 trusted, 3 internet, 4 restricted.
    read.is_ok()
        && text
            .split(|&b| b == b'\n')
            .filter_map(|line| line.trim_ascii().strip_prefix(b"ZoneId="))
            .any(|zone| matches!(zone, b"3" | b"4"))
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
        std::fs::write(&path, b"other").unwrap();
        assert!(source.read_up_to(0, 2, &cancel).is_err());
    }
}
