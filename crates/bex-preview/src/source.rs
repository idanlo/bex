//! Where bytes come from: memory, a file on disk, and an adapter for decoders that want `Read + Seek`.
//!
//! The plain sources here are enough to run a provider from a test or the command line. Sources for other backends
//! (S3 through a block cache), the placeholder check and the `IStream` adapter for Windows decoders belong to the
//! pipeline and are added in this module by its owner.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::api::{ByteSource, Cancel, Reach};

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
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
pub struct FileSource {
    file: File,
    path: PathBuf,
    len: u64,
    reach: Reach,
}

impl FileSource {
    /// Opens `path` for reading. `reach` is what the caller knows about where it is.
    pub fn open(path: impl Into<PathBuf>, reach: Reach) -> io::Result<Self> {
        let path = path.into();
        let file = File::open(&path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            path,
            len,
            reach,
        })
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
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            match self.file.seek_read(buf, offset) {
                // Windows reports reading at the end as an error; everyone else as zero bytes.
                Err(error) if error.raw_os_error() == Some(38) => Ok(0),
                other => other,
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_at(buf, offset)
        }
    }

    fn reach(&self) -> Reach {
        self.reach
    }
}

/// A [`ByteSource`] as `Read + Seek`, for zip, spreadsheet and image decoders.
///
/// It does not buffer: wrap it in a `BufReader` for decoders that read byte by byte. Cancelling shows up as an error
/// of kind `Interrupted`, which `Fail::from` turns into `Fail::Cancelled`.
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
        let n = self.source.read_at(self.position, buf, &self.cancel)?;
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
    }
}
