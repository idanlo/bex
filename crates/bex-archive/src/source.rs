//! The bytes of an archive file, wherever it is.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    sync::Arc,
};

use bex_core::{
    backend::Backend,
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
    path::LocalPath,
};
use parking_lot::Mutex;

use crate::error::damaged;

/// Bytes that several threads read at offsets, without a shared position.
pub(crate) trait Source: Send + Sync {
    fn len(&self) -> u64;

    /// Reads at most a buffer full. 0 only at the end.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;

    /// The same bytes through a handle of its own, for one more thread. `None` if that would gain nothing.
    ///
    /// Windows lets only one thread at a time use a handle, so threads that share one wait for each other.
    fn another(&self) -> Option<Arc<dyn Source>> {
        None
    }
}

pub(crate) fn read_exact_at(
    source: &dyn Source,
    mut offset: u64,
    mut buf: &mut [u8],
) -> Result<()> {
    while !buf.is_empty() {
        match source.read_at(offset, buf) {
            Ok(0) => return Err(damaged("the file ends too early")),
            Ok(n) => {
                offset += n as u64;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// A file on a disk or a share.
pub(crate) struct FileSource {
    file: File,
    path: Option<LocalPath>,
    len: u64,
}

impl FileSource {
    pub fn open(path: &LocalPath) -> Result<Self> {
        let file = File::open(path.to_path_buf())?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            path: Some(path.clone()),
            len,
        })
    }

    /// A file without a name: a temporary one that goes away with this value.
    pub fn unnamed(file: File, len: u64) -> Self {
        Self {
            file,
            path: None,
            len,
        }
    }
}

impl Source for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            match self.file.seek_read(buf, offset) {
                // ERROR_HANDLE_EOF: Windows reports the end as an error, everyone else as zero bytes.
                Err(e) if e.raw_os_error() == Some(38) => Ok(0),
                other => other,
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_at(buf, offset)
        }
    }

    fn another(&self) -> Option<Arc<dyn Source>> {
        let other = Self::open(self.path.as_ref()?).ok()?;
        // Somebody may have put another file there since.
        (other.len == self.len).then(|| Arc::new(other) as Arc<dyn Source>)
    }
}

impl Source for Vec<u8> {
    fn len(&self) -> u64 {
        Vec::len(self) as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = usize::try_from(offset).map_or(Vec::len(self), |o| o.min(Vec::len(self)));
        let n = buf.len().min(Vec::len(self) - start);
        buf[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

/// A file that is read in pieces through its backend, such as an object in S3.
struct Ranged {
    backend: Arc<dyn Backend>,
    at: Location,
    len: u64,
    /// The newest pieces, most recent last.
    pieces: Mutex<Vec<(u64, Arc<Vec<u8>>)>>,
}

/// Large enough that a request is worth its round trip, small enough to wait for.
const PIECE: u64 = 1 << 20;
const PIECES: usize = 16;

impl Ranged {
    fn piece(&self, number: u64) -> io::Result<Arc<Vec<u8>>> {
        let mut pieces = self.pieces.lock();
        if let Some(at) = pieces.iter().position(|(n, _)| *n == number) {
            let piece = pieces.remove(at);
            let data = piece.1.clone();
            pieces.push(piece);
            return Ok(data);
        }
        drop(pieces); // other threads can fetch other pieces meanwhile
        let start = number * PIECE;
        let mut data = Vec::new();
        self.backend
            .open_read(&self.at, Some(start..(start + PIECE).min(self.len)))
            .map_err(io::Error::other)?
            .read_to_end(&mut data)?;
        let data = Arc::new(data);
        let mut pieces = self.pieces.lock();
        if pieces.len() == PIECES {
            pieces.remove(0);
        }
        pieces.push((number, data.clone()));
        Ok(data)
    }
}

impl Source for Ranged {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let piece = self.piece(offset / PIECE)?;
        piece.read_at(offset % PIECE, buf)
    }
}

/// Opens an archive file through the backend that holds it.
///
/// A file on a disk is read where it is, and one in S3 in pieces. A file inside another archive is taken out first:
/// jumping around in packed data means unpacking it from the start each time. That is `NoSpace` if it is larger than
/// `most`, which is only asked for then.
pub(crate) fn open(
    backend: &Arc<dyn Backend>,
    at: &Location,
    most: impl FnOnce() -> u64,
    cancel: &Cancel,
) -> Result<Arc<dyn Source>> {
    match at {
        Location::Local(path) => FileSource::open(path)
            .map(|file| Arc::new(file) as Arc<dyn Source>)
            .map_err(|e| e.at(at)),
        Location::Archive { .. } => {
            let most = most();
            let mut spool = Spool::default();
            let mut file = backend.open_read(at, None)?.take(most.saturating_add(1));
            if copy(&mut file, &mut spool, cancel).map_err(|e| e.or_at(at))? > most {
                return Err(Error::from(ErrorKind::NoSpace).at(at));
            }
            Ok(spool.finish()?)
        }
        _ => Ok(Arc::new(Ranged {
            len: backend.stat(at)?.size,
            backend: backend.clone(),
            at: at.clone(),
            pieces: Mutex::default(),
        })),
    }
}

/// Copies everything, in pieces, and stops when told.
pub(crate) fn copy(from: &mut dyn Read, to: &mut dyn Write, cancel: &Cancel) -> Result<u64> {
    let mut buffer = vec![0; 256 * 1024];
    let mut total = 0;
    loop {
        cancel.check()?;
        match from.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                to.write_all(&buffer[..n])?;
                total += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(crate::error::from_decoder(e)),
        }
    }
}

/// Takes unpacked data that is needed more than once: in memory while it is small, then in a temporary file that
/// disappears with the last one who reads it, also when Bex crashes.
#[derive(Default)]
pub(crate) struct Spool {
    memory: Vec<u8>,
    file: Option<(File, u64)>,
}

const SPOOL_IN_MEMORY: usize = 8 << 20;

impl Spool {
    pub fn len(&self) -> u64 {
        self.file
            .as_ref()
            .map_or(self.memory.len() as u64, |file| file.1)
    }

    pub fn finish(mut self) -> Result<Arc<dyn Source>> {
        match self.file {
            Some((file, len)) => Ok(Arc::new(FileSource::unnamed(file, len))),
            None => {
                self.memory.shrink_to_fit();
                Ok(Arc::new(self.memory))
            }
        }
    }
}

impl Write for Spool {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.file.is_none() && self.memory.len() + data.len() > SPOOL_IN_MEMORY {
            let mut file = tempfile::tempfile()?;
            file.write_all(&self.memory)?;
            self.file = Some((file, self.memory.len() as u64));
            self.memory = Vec::new();
        }
        match &mut self.file {
            Some((file, len)) => {
                let n = file.write(data)?;
                *len += n as u64;
                Ok(n)
            }
            None => {
                self.memory.extend_from_slice(data);
                Ok(data.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A part of a source as a stream of its own.
#[derive(Clone)]
pub(crate) struct Section {
    source: Arc<dyn Source>,
    start: u64,
    len: u64,
    position: u64,
}

impl Section {
    /// A part that would go past the end is cut there.
    pub fn new(source: Arc<dyn Source>, start: u64, len: u64) -> Self {
        let start = start.min(source.len());
        Self {
            len: len.min(source.len() - start),
            start,
            position: 0,
            source,
        }
    }

    pub fn all(source: Arc<dyn Source>) -> Self {
        let len = source.len();
        Self::new(source, 0, len)
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// A part of this part. All of it without a range.
    pub fn part(self, range: Option<Range<u64>>) -> Self {
        let Some(range) = range else {
            return self;
        };
        let start = range.start.min(self.len);
        let len = range.end.min(self.len).saturating_sub(start);
        Self::new(self.source, self.start + start, len)
    }

    pub fn source(&self) -> &Arc<dyn Source> {
        &self.source
    }
}

impl Read for Section {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.position);
        let n = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        if n == 0 {
            return Ok(0);
        }
        let n = self
            .source
            .read_at(self.start + self.position, &mut buf[..n])?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Section {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match to {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.len, delta),
        };
        self.position = base
            .checked_add_signed(delta)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// A section for whoever reads little and jumps far. It keeps what it has when the position moves, unlike
/// `BufReader`, so walking over thousands of headers doesn't ask the disk for each of them.
pub(crate) struct Window {
    section: Section,
    held: Vec<u8>,
    start: u64,
}

const WINDOW: usize = 128 * 1024;

impl Window {
    pub fn new(section: Section) -> Self {
        Self {
            section,
            held: Vec::new(),
            start: 0,
        }
    }

    /// Where in `held` the position is, if it is there at all.
    fn offset(&self) -> Option<usize> {
        let offset = usize::try_from(self.section.position.checked_sub(self.start)?).ok()?;
        (offset < self.held.len()).then_some(offset)
    }
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let at = match self.offset() {
            Some(at) => at,
            None if buf.len() >= WINDOW => return self.section.read(buf),
            None => {
                self.start = self.section.position;
                self.held.resize(WINDOW, 0);
                let read = self.section.read(&mut self.held);
                self.section.position = self.start;
                self.held.truncate(*read.as_ref().unwrap_or(&0));
                read?;
                0
            }
        };
        let held = &self.held[at..];
        let n = held.len().min(buf.len());
        buf[..n].copy_from_slice(&held[..n]);
        self.section.position += n as u64;
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.section.seek(to)
    }
}

/// Skips to a range of a stream that can only be read forward.
pub(crate) fn cut(
    mut reader: Box<dyn Read + Send>,
    range: Option<Range<u64>>,
) -> Result<Box<dyn Read + Send>> {
    let Some(range) = range else {
        return Ok(reader);
    };
    if range.start > 0 {
        io::copy(&mut (&mut reader).take(range.start), &mut io::sink())
            .map_err(crate::error::from_decoder)?;
    }
    Ok(Box::new(reader.take(range.end.saturating_sub(range.start))))
}

/// Gives up on a decoder that takes too long.
pub(crate) struct Cancellable<R> {
    pub inner: R,
    pub cancel: Cancel,
}

impl<R: Read> Read for Cancellable<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other(Error::cancelled()));
        }
        self.inner.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::testing::MemBackend;

    #[test]
    fn sections_read_and_seek() {
        let source: Arc<dyn Source> = Arc::new(b"0123456789".to_vec());
        let mut text = String::new();
        let mut part = Section::new(source.clone(), 2, 5);
        part.read_to_string(&mut text).unwrap();
        assert_eq!(text, "23456");
        assert_eq!(part.seek(SeekFrom::End(-2)).unwrap(), 3);
        text.clear();
        part.read_to_string(&mut text).unwrap();
        assert_eq!(text, "56");
        assert!(part.seek(SeekFrom::Current(-6)).is_err());
        for (start, len) in [(8, 100), (100, 1), (u64::MAX, u64::MAX)] {
            let mut all = Vec::new();
            Section::new(source.clone(), start, len)
                .read_to_end(&mut all)
                .unwrap();
            assert_eq!(all.len(), 10usize.saturating_sub(start.min(10) as usize));
        }
    }

    #[test]
    fn a_window_reads_what_a_section_reads() {
        let data: Vec<u8> = (0..WINDOW * 3 + 11).map(|i| (i % 241) as u8).collect();
        let source: Arc<dyn Source> = Arc::new(data.clone());
        let mut window = Window::new(Section::all(source));
        let mut at = 0;
        for (skip, len) in [
            (0, 10),
            (5, 512),
            (WINDOW, 100),
            (3, WINDOW + 50),
            (20_000, 7000),
        ] {
            at = window.seek(SeekFrom::Start((at + skip) as u64)).unwrap() as usize;
            let mut part = Vec::new();
            (&mut window)
                .take(len as u64)
                .read_to_end(&mut part)
                .unwrap();
            assert!(part == data[at..(at + len).min(data.len())], "{at} {len}");
            at += len;
        }
        window.seek(SeekFrom::Start(3)).unwrap();
        let mut byte = [0];
        window.read_exact(&mut byte).unwrap();
        assert_eq!(byte[0], data[3]);
        window.seek(SeekFrom::End(0)).unwrap();
        assert_eq!(window.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn a_spool_moves_to_a_file_when_it_grows() {
        for size in [0, 1000, SPOOL_IN_MEMORY + 5] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut spool = Spool::default();
            for part in data.chunks(300_000) {
                spool.write_all(part).unwrap();
            }
            assert_eq!(spool.len(), size as u64);
            assert_eq!(spool.file.is_some(), size > SPOOL_IN_MEMORY);
            let source = spool.finish().unwrap();
            let mut back = vec![0; size];
            read_exact_at(&*source, 0, &mut back).unwrap();
            assert!(back == data);
            assert!(read_exact_at(&*source, size as u64, &mut [0]).is_err());
        }
    }

    #[test]
    fn far_files_are_read_in_pieces() {
        let far = Arc::new(MemBackend::new());
        let at = Location::parse("s3://bucket/a.zip").unwrap();
        let data: Vec<u8> = (0..PIECE as usize * 3 + 7)
            .map(|i| (i % 253) as u8)
            .collect();
        far.add_file(&at, data.clone());
        let backend: Arc<dyn Backend> = far;
        let source = open(&backend, &at, || 0, &Cancel::new()).unwrap();
        assert_eq!(source.len(), data.len() as u64);
        let mut across = vec![0; 100];
        read_exact_at(&*source, PIECE - 50, &mut across).unwrap();
        assert_eq!(across, data[PIECE as usize - 50..PIECE as usize + 50]);
        let mut all = Vec::new();
        Section::all(source).read_to_end(&mut all).unwrap();
        assert!(all == data);
    }
}
