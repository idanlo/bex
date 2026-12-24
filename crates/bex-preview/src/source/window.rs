//! Buffered reading for decoders that jump around in small steps.

use std::{
    io::{self, BufRead, Read, Seek, SeekFrom},
    sync::Arc,
};

use crate::api::{ByteSource, Cancel};

/// A [`ByteSource`] as `Read + Seek + BufRead` with a window of bytes that survives seeking.
///
/// `BufReader` throws its buffer away on every seek, and archive and picture decoders seek all the time by a few
/// bytes. This one reads again only when the position leaves the window. The window starts small, so that looking at a
/// header costs little, and grows while reading goes on in order.
pub struct WindowReader {
    source: Arc<dyn ByteSource>,
    cancel: Cancel,
    window: Vec<u8>,
    /// Where the window starts in the file.
    start: u64,
    position: u64,
    next: usize,
}

const FIRST: usize = 16 << 10;
const LARGEST: usize = 1 << 20;

impl WindowReader {
    /// A reader at the start of `source` that stops when `cancel` is set, with an error that `Fail::from` turns into
    /// `Fail::Cancelled`.
    pub fn new(source: Arc<dyn ByteSource>, cancel: Cancel) -> Self {
        Self {
            source,
            cancel,
            window: Vec::new(),
            start: 0,
            position: 0,
            next: FIRST,
        }
    }

    /// The source's length.
    pub fn len(&self) -> u64 {
        self.source.len()
    }

    /// Whether the source has no bytes.
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// What is in the window at the position.
    fn ahead(&self) -> &[u8] {
        let at = self.position.checked_sub(self.start);
        at.and_then(|at| self.window.get(usize::try_from(at).ok()?..))
            .unwrap_or(&[])
    }

    fn fill(&mut self) -> io::Result<()> {
        let in_order = self.position == self.start + self.window.len() as u64;
        self.next = if in_order {
            (self.next * 2).min(LARGEST)
        } else {
            FIRST
        };
        // One call only: a source over a network answers with what it has.
        let left = self.source.len().saturating_sub(self.position);
        self.window.resize(
            self.next.min(usize::try_from(left).unwrap_or(usize::MAX)),
            0,
        );
        self.start = self.position;
        let read = if self.window.is_empty() {
            Ok(0)
        } else {
            self.source
                .read_at(self.position, &mut self.window, &self.cancel)
        };
        self.window.truncate(*read.as_ref().unwrap_or(&0));
        read.map(|_| ()).map_err(super::for_read)
    }
}

impl BufRead for WindowReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.ahead().is_empty() {
            self.fill()?;
        }
        Ok(self.ahead())
    }

    fn consume(&mut self, amount: usize) {
        self.position += amount as u64;
    }
}

impl Read for WindowReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(super::for_read(super::interrupted()));
        }
        if self.ahead().is_empty() && buf.len() >= LARGEST {
            // Larger than the window would be: straight into the caller's memory.
            let read = self
                .source
                .read_at(self.position, buf, &self.cancel)
                .map_err(super::for_read)?;
            self.position += read as u64;
            return Ok(read);
        }
        let ahead = self.fill_buf()?;
        let count = ahead.len().min(buf.len());
        buf[..count].copy_from_slice(&ahead[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl Seek for WindowReader {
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
    use crate::{api::Reach, source::MemSource};
    use std::{
        path::Path,
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
    };

    struct Counting(MemSource, AtomicUsize);

    impl ByteSource for Counting {
        fn len(&self) -> u64 {
            self.0.len()
        }
        fn local_path(&self) -> Option<&Path> {
            None
        }
        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            self.1.fetch_add(1, Relaxed);
            self.0.read_at(offset, buf, cancel)
        }
        fn reach(&self) -> Reach {
            Reach::Local
        }
    }

    #[test]
    fn small_jumps_stay_in_the_window() {
        let bytes: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        let source = Arc::new(Counting(MemSource::new(bytes.clone()), AtomicUsize::new(0)));
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        let mut two = [0; 2];
        for at in [0u64, 900, 10, 12_000, 5] {
            reader.seek(SeekFrom::Start(at)).unwrap();
            reader.read_exact(&mut two).unwrap();
            assert_eq!(two, bytes[at as usize..][..2]);
        }
        assert_eq!(source.1.load(Relaxed), 1);

        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert!(all == bytes);
        assert!(source.1.load(Relaxed) < 12);
        assert_eq!(reader.seek(SeekFrom::End(5)).unwrap(), 100_005);
        assert_eq!(reader.read(&mut two).unwrap(), 0);
        assert!(reader.seek(SeekFrom::Current(-200_000)).is_err());
    }
}
