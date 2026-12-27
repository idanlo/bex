//! Buffered reading for decoders that jump around in small steps.

use std::{
    io::{self, BufRead, Read, Seek, SeekFrom},
    sync::Arc,
};

use super::MemSource;
use crate::api::{ByteSource, Cancel};

/// A [`ByteSource`] as `Read + Seek + BufRead` with windows of bytes that survive seeking.
///
/// `BufReader` throws its buffer away on every seek, and archive and picture decoders seek all the time by a few
/// bytes. Each read of the source is a round trip to a server when the file is on a share, so this one reads again only
/// when the position leaves its windows. There are two: a decoder goes back to the header of the part it has just read,
/// or a table at the end of the file while it reads the start.
///
/// The first window is small, so that looking at a header costs little. They grow while reading goes on in order, in
/// either direction (a bitmap has its last row first) and also over [short gaps](GAP), up to [`LARGEST`]. So this holds two
/// megabytes at most, until it is dropped.
pub struct WindowReader {
    source: Arc<dyn ByteSource>,
    cancel: Cancel,
    /// The one that was used last comes first.
    windows: Vec<Window>,
    position: u64,
    /// [`GAP`], or none.
    gap: u64,
    /// All of it, if it is in memory already: then there are no windows, and nothing is copied into one.
    whole: Option<Arc<Vec<u8>>>,
}

struct Window {
    /// Where it starts in the file.
    start: u64,
    bytes: Vec<u8>,
    /// How much was asked for. The next one in order is twice as large.
    size: usize,
}

impl Window {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    fn holds(&self, position: u64) -> bool {
        (self.start..self.end()).contains(&position)
    }
}

/// What `Read` does by itself for `read_to_end`, where the reader has an own one.
struct Plain<'a>(&'a mut WindowReader);

impl Read for Plain<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

const FIRST: usize = 16 << 10;
const LARGEST: usize = 1 << 20;
const WINDOWS: usize = 2;

/// Leaving out less than this doesn't end the order: reading so much along takes a network no longer than another round
/// trip. The parts of a PNG are 8 or 64 KB, and Windows looks at the head of each before it reads the first.
const GAP: u64 = 64 << 10;

impl WindowReader {
    /// A reader at the start of `source` that stops when `cancel` is set, with an error that `Fail::from` turns into
    /// `Fail::Cancelled`.
    pub fn new(source: Arc<dyn ByteSource>, cancel: Cancel) -> Self {
        Self {
            source,
            cancel,
            windows: Vec::new(),
            position: 0,
            gap: GAP,
            whole: None,
        }
    }

    /// The same over bytes in memory, as quick as a `Cursor`. It is not a `Cursor` so that the picture decoders are in the
    /// program once: they are made anew for every type that they read from.
    pub fn over(bytes: Arc<Vec<u8>>, cancel: Cancel) -> Self {
        // Nothing asks the source: all there is to read is in `whole`.
        let nothing = Arc::new(MemSource::new(Vec::new()));
        Self {
            whole: Some(bytes),
            ..Self::new(nothing, cancel)
        }
    }

    /// The same for somebody who only wants headers and skips what is between them: nothing of that is read along. Of a
    /// large tar it would be nearly all, and on a share there is an own way to read from one header to the next, which
    /// tells by the places that are asked for how far apart they are.
    pub fn without_gaps(self) -> Self {
        Self { gap: 0, ..self }
    }

    /// The source's length.
    pub fn len(&self) -> u64 {
        match &self.whole {
            Some(bytes) => bytes.len() as u64,
            None => self.source.len(),
        }
    }

    /// Whether the source has no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Puts the window with the position in front, if there is one.
    fn find(&mut self) -> bool {
        let found = self.windows.iter().position(|w| w.holds(self.position));
        if let Some(at) = found {
            self.windows[..=at].rotate_right(1);
        }
        found.is_some()
    }

    /// What is in the window at the position, after [`find`](Self::find) or [`fill`](Self::fill).
    fn ahead(&self) -> &[u8] {
        if let Some(bytes) = &self.whole {
            let at = usize::try_from(self.position).ok();
            return at.and_then(|at| bytes.get(at..)).unwrap_or_default();
        }
        let window = self.windows.first().filter(|w| w.holds(self.position));
        window.map_or(&[], |w| &w.bytes[(self.position - w.start) as usize..])
    }

    /// Where the next window starts, how long it is, and its size for the one after it.
    fn next(&self) -> (u64, u64, usize) {
        let at = self.position;
        let twice = |w: &Window| (w.size * 2).min(LARGEST);
        let forward = |w: &&Window| (w.end()..=w.end().saturating_add(self.gap)).contains(&at);
        if let Some(before) = self.windows.iter().find(forward) {
            let size = twice(before);
            return (at, size as u64, size);
        }
        let backward = |w: &&Window| w.start > at && w.start - at <= self.gap;
        if let Some(after) = self.windows.iter().find(backward) {
            let size = twice(after);
            let start = after.start.saturating_sub(size as u64).min(at);
            return (start, after.start - start, size);
        }
        // The very start is mostly read on from.
        let size = if self.windows.is_empty() && at == 0 {
            FIRST * 2
        } else {
            FIRST
        };
        (at, size as u64, size)
    }

    /// Reads a window with the position in it. There is none if the position is past the end: whoever looks there, to see
    /// that it is the end or because a damaged file says so, reads on where it was.
    fn fill(&mut self) -> io::Result<()> {
        if self.position >= self.source.len() {
            return Ok(());
        }
        let (start, len, size) = self.next();
        let len = len.min(self.source.len().saturating_sub(start)) as usize;
        // The memory of the one that was not used for longest.
        let mut bytes = if self.windows.len() < WINDOWS {
            Vec::new()
        } else {
            self.windows.pop().map(|w| w.bytes).unwrap_or_default()
        };
        bytes.reserve_exact(len.saturating_sub(bytes.len()));
        bytes.resize(len, 0);
        let mut done = 0;
        // One call, because a source over a network answers with what it has; more only if the position isn't in it.
        while done < len && start + done as u64 <= self.position {
            match self
                .source
                .read_at(start + done as u64, &mut bytes[done..], &self.cancel)
                .map_err(super::for_read)?
            {
                0 => break,
                n => done += n,
            }
        }
        bytes.truncate(done);
        // Nothing comes of a file that was cut short meanwhile.
        if done > 0 {
            self.windows.insert(0, Window { start, bytes, size });
        }
        Ok(())
    }
}

impl BufRead for WindowReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.whole.is_none() && !self.find() {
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
        if self.whole.is_none() && buf.len() >= LARGEST && !self.find() {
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

    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(super::for_read(super::interrupted()));
        }
        if self.whole.is_none() {
            return Plain(self).read_to_end(buf);
        }
        // In one step, and into memory of the right size.
        let rest = self.ahead();
        buf.try_reserve_exact(rest.len())?;
        buf.extend_from_slice(rest);
        let count = rest.len();
        self.consume(count);
        Ok(count)
    }
}

impl Seek for WindowReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match to {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.len(), delta),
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

    /// Counts the reads, and the bytes that they bring. The most that one of them brings is a third number.
    struct Counting(MemSource, AtomicUsize, AtomicUsize, usize);

    impl Counting {
        fn of(len: usize) -> Arc<Self> {
            Self::answering(len, usize::MAX)
        }

        fn answering(len: usize, most: usize) -> Arc<Self> {
            let bytes: Vec<u8> = (0..len as u32).map(byte).collect();
            Arc::new(Self(
                MemSource::new(bytes),
                AtomicUsize::new(0),
                AtomicUsize::new(0),
                most,
            ))
        }

        /// Reads and bytes so far.
        fn count(&self) -> (usize, usize) {
            (self.1.load(Relaxed), self.2.load(Relaxed))
        }
    }

    /// What stands at a place of the test files. Never the same for two places nearby.
    fn byte(at: u32) -> u8 {
        (at.wrapping_mul(2_654_435_761) >> 24) as u8
    }

    /// Reads as Windows' decoders do, and looks whether it is right.
    fn look(reader: &mut WindowReader, at: usize, len: usize) {
        let mut bytes = vec![0; len];
        reader.seek(SeekFrom::Start(at as u64)).unwrap();
        reader.read_exact(&mut bytes).unwrap();
        assert!((at..).zip(&bytes).all(|(at, b)| byte(at as u32) == *b));
        let held: usize = reader.windows.iter().map(|w| w.bytes.capacity()).sum();
        assert!(held <= WINDOWS * LARGEST, "{held}");
        assert!(reader.windows.len() <= WINDOWS);
    }

    impl ByteSource for Counting {
        fn len(&self) -> u64 {
            self.0.len()
        }
        fn local_path(&self) -> Option<&Path> {
            None
        }
        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            let most = buf.len().min(self.3);
            let n = self.0.read_at(offset, &mut buf[..most], cancel)?;
            self.1.fetch_add(1, Relaxed);
            self.2.fetch_add(n, Relaxed);
            Ok(n)
        }
        fn reach(&self) -> Reach {
            Reach::Local
        }
    }

    #[test]
    fn bytes_in_memory_read_as_a_cursor_does() {
        let bytes: Vec<u8> = (0..100_000).map(byte).collect();
        let mut reader = WindowReader::over(Arc::new(bytes.clone()), Cancel::new());
        assert_eq!(reader.len(), 100_000);
        for at in [0, 99_990, 70_000, 5] {
            look(&mut reader, at, 10);
        }
        assert!(reader.windows.is_empty(), "nothing is copied");
        assert_eq!(reader.seek(SeekFrom::End(-7)).unwrap(), 99_993);
        let mut rest = Vec::new();
        assert_eq!(reader.read_to_end(&mut rest).unwrap(), 7);
        assert_eq!(rest, bytes[99_993..]);
        assert_eq!(reader.read(&mut [0; 4]).unwrap(), 0);
        reader.seek(SeekFrom::Start(1 << 40)).unwrap();
        assert_eq!(reader.read_to_end(&mut rest).unwrap(), 0);

        let cancel = Cancel::new();
        let mut reader = WindowReader::over(Arc::new(bytes), cancel.clone());
        cancel.cancel();
        assert!(reader.read(&mut [0; 4]).is_err());
        assert!(reader.read_to_end(&mut rest).is_err());
    }

    #[test]
    fn small_jumps_stay_in_the_window() {
        let source = Counting::of(100_000);
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        for at in [0, 900, 10, 12_000, 5] {
            look(&mut reader, at, 2);
        }
        assert_eq!(source.count().0, 1);

        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert!((0..100_000).map(byte).eq(all));
        assert!(source.count().0 < 5);
        assert_eq!(reader.seek(SeekFrom::End(5)).unwrap(), 100_005);
        assert_eq!(reader.read(&mut [0; 2]).unwrap(), 0);
        assert!(reader.seek(SeekFrom::Current(-200_000)).is_err());
    }

    /// Windows reads the head of every part of a PNG, and then part by part, each time with a look back at its head.
    /// It was one read for each head.
    #[test]
    fn the_parts_of_a_png_take_few_reads() {
        const MB: usize = 1 << 20;
        for part in [8 << 10, 64 << 10] {
            let source = Counting::of(12 * MB);
            let mut reader = WindowReader::new(source.clone(), Cancel::new());
            let heads: Vec<usize> = (33..12 * MB - part - 12).step_by(part + 12).collect();
            for head in &heads {
                look(&mut reader, *head, 8);
            }
            let (reads, bytes) = source.count();
            assert!(reads < 20 && bytes <= 13 * MB, "{reads} {bytes}");
            for head in &heads {
                look(&mut reader, *head, 8);
                for at in (0..part).step_by(5120) {
                    look(&mut reader, head + 8 + at, 5120.min(part - at));
                }
                look(&mut reader, *head, 8);
            }
            let (reads, bytes) = source.count();
            assert!(reads < 40 && bytes <= 26 * MB, "{reads} {bytes}");
        }
    }

    /// A decoder looks at the start, at the end, and reads until nothing more comes. That costs no window.
    #[test]
    fn the_end_of_the_file_is_no_place_to_read() {
        let source = Counting::of(1_000_000);
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        for turn in 0..50 {
            look(&mut reader, 100 * turn, 8);
            look(&mut reader, 999_000, 1000);
            for past in [0, 1, 70_000, u64::MAX - 1_000_000] {
                reader.seek(SeekFrom::Start(1_000_000 + past)).unwrap();
                assert_eq!(reader.read(&mut [0; 2]).unwrap(), 0);
            }
        }
        let (reads, bytes) = source.count();
        assert!(reads == 2 && bytes < 3 * FIRST, "{reads} {bytes}");
    }

    /// The last row of a bitmap comes first.
    #[test]
    fn backwards_is_an_order_too() {
        const ROW: usize = 9000;
        let source = Counting::of(ROW * 1000 + 54);
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        look(&mut reader, 0, 54);
        for row in (0..1000).rev() {
            look(&mut reader, 54 + row * ROW, ROW);
        }
        let (reads, bytes) = source.count();
        assert!(reads < 20, "{reads}");
        assert!(bytes < ROW * 1000 + 100_000, "{bytes}");
    }

    /// Far apart it stays small: the pages of a scan in a PDF, the tables of a TIFF.
    #[test]
    fn far_jumps_read_little() {
        let source = Counting::of(20 << 20);
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        for page in 0..25 {
            let at = 5000 + page * 700_000;
            for (part, len) in [(0, 256), (0, 8192), (8192, 256)] {
                look(&mut reader, at + part, len);
            }
        }
        assert_eq!(source.count(), (25, 25 * FIRST));
    }

    /// One at the start and one at the end, in turns.
    #[test]
    fn two_places_are_read_in_order() {
        let source = Counting::of(8 << 20);
        let mut reader = WindowReader::new(source.clone(), Cancel::new());
        for at in (0..2 << 20).step_by(1000) {
            look(&mut reader, at, 1000);
            look(&mut reader, (6 << 20) + at / 1000 * 8, 8);
        }
        assert!(source.count().0 < 16, "{:?}", source.count());
    }

    /// A server that answers with a part of what it was asked for, and a source that ends in between.
    #[test]
    fn short_answers_are_enough() {
        let source = Counting::answering(400_000, 1000);
        let mut reader = WindowReader::new(source, Cancel::new());
        for at in (0..390_000).rev().step_by(7919) {
            look(&mut reader, at, 9000);
        }
        for at in (0..390_000).step_by(30_011) {
            look(&mut reader, at, 9000);
        }
    }

    #[test]
    fn a_failed_read_leaves_nothing_wrong() {
        let source = Counting::of(3 << 20);
        let cancel = Cancel::new();
        let mut reader = WindowReader::new(source, cancel.clone());
        look(&mut reader, 0, 10);
        cancel.cancel();
        reader.seek(SeekFrom::Start(1 << 20)).unwrap();
        assert!(reader.fill_buf().is_err());
        assert!(reader.windows.iter().all(|w| w.start == 0));
    }
}
