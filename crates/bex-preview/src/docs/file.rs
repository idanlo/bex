//! A document's bytes as `Read + Seek`, for readers that live longer than the request that opened them, and in few reads:
//! see [`Near`].

use std::{
    io::{self, BufReader, Read, Seek, SeekFrom},
    ops::RangeInclusive,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use crate::{
    api::{ByteSource, Cancel, Fail, Reach},
    model::Cut,
};

/// Buffered, because zip and XML readers ask for a few bytes at a time.
pub type File = BufReader<Bytes>;

/// Reads from a [`ByteSource`] until its request is cancelled.
///
/// Cancelling is an error of kind `Other` here. `Interrupted` says "try again", and that is what `read_exact`,
/// `read_to_end` and XML readers do, for ever.
pub struct Bytes {
    source: Arc<dyn ByteSource>,
    position: u64,
    switch: Switch,
}

/// Which request the reading is for.
#[derive(Clone)]
pub struct Switch(Arc<Mutex<Cancel>>);

impl Switch {
    pub fn set(&self, cancel: &Cancel) {
        *self.0.lock() = cancel.clone();
    }
}

pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> (File, Switch) {
    let switch = Switch(Arc::new(Mutex::new(cancel.clone())));
    let bytes = Bytes {
        source,
        position: 0,
        switch: switch.clone(),
    };
    (BufReader::with_capacity(32 << 10, bytes), switch)
}

/// A file up to this size is read whole: most letters and lists are. That takes 10 ms at a gigabit and 90 at a hundred
/// megabits a second, and the thirty small reads for the parts of a small workbook take thirty round trips. Up to a
/// [`PIECE`] it is one read. Of more, a piece shows first how quick the server is: nothing can break off a read that is under
/// way, and over a slow VPN a megabyte takes a second, in which the file can't be closed either.
const WHOLE: u64 = 1 << 20;
/// Of a larger one: what is read where a reader jumps to. More of it once reading goes on from there, for as long as the
/// server is quick, and less where it is slow.
const PIECE: u64 = 256 << 10;
const PIECES: RangeInclusive<u64> = 64 << 10..=1 << 20;
const QUICK: Duration = Duration::from_millis(50);
const SLOW: Duration = Duration::from_millis(200);

/// A file on a disk or a share that is read in few large pieces, however small the ones are that are asked for. Each read
/// is a question to the server and its answer, and zip and XML readers ask for a few kilobytes at a time.
///
/// Keeps a small file, or the end of a larger one, where a zip file has its directory, and the piece that was read last:
/// 1.25 MB at most. It all goes with [`release`](ByteSource::release), and with the last one who has it.
pub struct Near {
    source: Arc<dyn ByteSource>,
    kept: Mutex<Kept>,
    /// Bytes in `kept`, for whoever can't wait until a read is done.
    held: AtomicUsize,
}

#[derive(Default)]
struct Kept {
    /// The first bytes, if somebody has read them before.
    head: Piece,
    /// All of a small file.
    end: Piece,
    last: Piece,
    /// How much to read next if it goes on from there.
    next: u64,
}

/// Bytes of the file, and where they are in it.
#[derive(Default)]
struct Piece {
    at: u64,
    bytes: Vec<u8>,
}

impl Piece {
    fn from(&self, offset: u64) -> Option<&[u8]> {
        let at = usize::try_from(offset.checked_sub(self.at)?).ok()?;
        self.bytes.get(at..).filter(|rest| !rest.is_empty())
    }

    fn until(&self) -> u64 {
        self.at + self.bytes.len() as u64
    }
}

impl Kept {
    fn own_bytes(&self) -> usize {
        self.head.bytes.len() + self.end.bytes.len() + self.last.bytes.len()
    }
}

impl Near {
    /// The source as it is best read. What comes in blocks of its own, or is in memory anyway, stays as it is: a file in
    /// S3 or in an archive.
    pub fn over(source: &Arc<dyn ByteSource>) -> Arc<dyn ByteSource> {
        match Self::new(source) {
            Some(near) => near,
            None => source.clone(),
        }
    }

    pub fn new(source: &Arc<dyn ByteSource>) -> Option<Arc<Self>> {
        Self::knowing(source, Vec::new())
    }

    /// The same with the first bytes of the file, which are not read again.
    pub fn knowing(source: &Arc<dyn ByteSource>, head: Vec<u8>) -> Option<Arc<Self>> {
        let file = source.local_path().is_some() || source.reach() == Reach::Share;
        let has = source.keeps_what_it_reads() || source.reads_pieces();
        (file && !has).then(|| {
            Arc::new(Self {
                source: source.clone(),
                held: AtomicUsize::new(head.len()),
                kept: Mutex::new(Kept {
                    head: Piece { at: 0, bytes: head },
                    ..Kept::default()
                }),
            })
        })
    }

    /// Lets go of what was read last. A small file stays, and so does the end.
    pub fn rest(&self) {
        let mut kept = self.kept.lock();
        kept.last = Piece::default();
        self.held.store(kept.own_bytes(), Relaxed);
    }

    /// Bytes that this keeps itself.
    pub fn own_bytes(&self) -> usize {
        self.held.load(Relaxed)
    }

    /// Reads one piece, in one call: whoever wants more asks again.
    fn piece(&self, at: u64, len: u64, cancel: &Cancel) -> io::Result<Piece> {
        let mut bytes = vec![0; len as usize];
        let read = self.source.read_at(at, &mut bytes, cancel)?;
        bytes.truncate(read);
        Ok(Piece { at, bytes })
    }

    /// Reads all of a small file.
    fn whole(&self, cancel: &Cancel) -> io::Result<Piece> {
        let len = self.source.len();
        let mut bytes = Vec::with_capacity(len as usize);
        let mut next = PIECE;
        loop {
            let start = Instant::now();
            let at = bytes.len() as u64;
            let more = self.piece(at, next.min(len - at), cancel)?;
            bytes.extend_from_slice(&more.bytes);
            if more.bytes.is_empty() || bytes.len() as u64 >= len {
                return Ok(Piece { at: 0, bytes });
            }
            next = if start.elapsed() < QUICK { len } else { PIECE };
        }
    }
}

impl ByteSource for Near {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn local_path(&self) -> Option<&Path> {
        self.source.local_path()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        // Another one may be reading, from a server that takes its time.
        let mut kept = loop {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if let Some(kept) = self.kept.try_lock_for(Duration::from_millis(5)) {
                break kept;
            }
        };
        let len = self.source.len();
        if offset >= len || buf.is_empty() {
            return Ok(0);
        }
        let end = if len <= WHOLE { 0 } else { len - PIECE }; // 0: all of it is kept
        let kept = &mut *kept;
        let piece = if kept.head.from(offset).is_some() {
            &kept.head
        } else if end == 0 {
            if kept.end.from(offset).is_none() {
                kept.end = self.whole(cancel)?;
            }
            &kept.end
        } else if offset >= end {
            // The second time only if a read brought less than it could.
            for at in [end, offset] {
                if kept.end.from(offset).is_none() {
                    kept.end = self.piece(at, len - at, cancel)?;
                }
            }
            &kept.end
        } else {
            if kept.last.from(offset).is_none() {
                let goes_on = !kept.last.bytes.is_empty() && offset == kept.last.until();
                let size = if goes_on { kept.next } else { PIECE };
                kept.last = Piece::default(); // so that there are never two of them
                let start = Instant::now();
                kept.last = self.piece(offset, size.min(end - offset), cancel)?;
                kept.next = match start.elapsed() {
                    took if took < QUICK => size * 2,
                    took if took > SLOW => size / 2,
                    _ => size,
                }
                .clamp(*PIECES.start(), *PIECES.end());
            }
            &kept.last
        };
        let there = piece.from(offset).unwrap_or_default();
        let count = there.len().min(buf.len());
        buf[..count].copy_from_slice(&there[..count]);
        self.held.store(kept.own_bytes(), Relaxed);
        Ok(count)
    }

    fn reach(&self) -> Reach {
        self.source.reach()
    }

    fn release(&self) {
        *self.kept.lock() = Kept::default();
        self.held.store(0, Relaxed);
        self.source.release();
    }

    fn is_outdated(&self) -> bool {
        self.source.is_outdated()
    }

    fn held_bytes(&self) -> usize {
        self.own_bytes() + self.source.held_bytes()
    }

    fn reads_pieces(&self) -> bool {
        true
    }

    fn cut(&self) -> Option<Cut> {
        self.source.cut()
    }
}

/// What an attempt came to. Readers have many errors for being cancelled in the middle; they are all the same to us.
pub fn settled<T>(result: Result<T, Fail>, cancel: &Cancel) -> Result<T, Fail> {
    match result {
        Err(_) if cancel.is_cancelled() => Err(Fail::Cancelled),
        result => result,
    }
}

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let cancel = self.switch.0.lock().clone();
        let n = match self.source.read_at(self.position, buf, &cancel) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return Err(io::Error::other("cancelled"));
            }
            result => result?,
        };
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Bytes {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match to {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.source.len(), delta),
        };
        let position = base.checked_add_signed(delta);
        self.position = position.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::source::MemSource;

    #[test]
    fn cancelling_ends_reading() {
        let cancel = Cancel::new();
        let (mut file, switch) = open(Arc::new(MemSource::new(*b"0123456789")), &cancel);
        file.seek(SeekFrom::End(-4)).unwrap();
        let mut rest = String::new();
        file.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "6789");
        cancel.cancel();
        file.seek(SeekFrom::Start(0)).unwrap();
        // With `Interrupted` this would not come back.
        assert!(file.read_to_end(&mut Vec::new()).is_err());
        switch.set(&Cancel::new());
        assert_eq!(file.read_to_end(&mut Vec::new()).unwrap(), 10);
    }

    /// A file on a share that says how often it was read, and how much.
    pub struct Counting {
        bytes: Vec<u8>,
        reach: Reach,
        /// Each read takes longer than [`QUICK`].
        pub slow: bool,
        pub reads: AtomicUsize,
        pub read: AtomicUsize,
    }

    impl Counting {
        pub fn new(bytes: Vec<u8>, reach: Reach) -> Arc<Self> {
            Arc::new(Self {
                bytes,
                reach,
                slow: false,
                reads: AtomicUsize::new(0),
                read: AtomicUsize::new(0),
            })
        }
    }

    impl ByteSource for Counting {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn local_path(&self) -> Option<&Path> {
            None
        }
        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.slow {
                std::thread::sleep(QUICK + Duration::from_millis(5));
            }
            let rest = self.bytes.get(offset as usize..).unwrap_or_default();
            let count = rest.len().min(buf.len());
            buf[..count].copy_from_slice(&rest[..count]);
            self.reads.fetch_add(1, Relaxed);
            self.read.fetch_add(count, Relaxed);
            Ok(count)
        }
        fn reach(&self) -> Reach {
            self.reach
        }
    }

    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|at| (at * 7 + at / 251) as u8).collect()
    }

    #[test]
    fn a_small_file_is_read_once() {
        let all = bytes(PIECE as usize);
        let source = Counting::new(all.clone(), Reach::Share);
        let near = Near::over(&(source.clone() as Arc<dyn ByteSource>));
        let cancel = Cancel::new();
        for at in [125_000, 3, 262_140, 12, 150_000] {
            let got = near.read_up_to(at as u64, 100, &cancel).unwrap();
            assert!(got == all[at..(at + 100).min(all.len())]);
        }
        assert_eq!(near.read_up_to(PIECE, 9, &cancel).unwrap(), b"");
        assert_eq!(source.reads.load(Relaxed), 1);
        assert_eq!(near.held_bytes(), PIECE as usize);
        near.release();
        assert_eq!(near.held_bytes(), 0);
        assert!(near.read_up_to(0, 10, &cancel).unwrap() == all[..10]);
        assert_eq!(source.reads.load(Relaxed), 2);
    }

    #[test]
    fn a_slow_server_is_asked_for_less_at_a_time() {
        let all = bytes(WHOLE as usize);
        let read = |slow: bool| {
            let mut source = Counting::new(all.clone(), Reach::Share);
            Arc::get_mut(&mut source).unwrap().slow = slow;
            let near = Near::over(&(source.clone() as Arc<dyn ByteSource>));
            assert!(
                near.read_up_to(700_000, 100, &Cancel::new()).unwrap() == all[700_000..700_100]
            );
            assert_eq!(source.read.load(Relaxed), all.len(), "nothing twice");
            source.reads.load(Relaxed)
        };
        assert_eq!((read(false), read(true)), (2, 4));
    }

    #[test]
    fn what_is_known_is_not_read_again() {
        let all = bytes(3 << 20);
        let source = Counting::new(all.clone(), Reach::Share);
        let shared = source.clone() as Arc<dyn ByteSource>;
        let near = Near::knowing(&shared, all[..4096].to_vec()).unwrap();
        let cancel = Cancel::new();
        assert!(near.read_up_to(0, 512, &cancel).unwrap() == all[..512]);
        assert_eq!((source.reads.load(Relaxed), near.held_bytes()), (0, 4096));
        // Across its end.
        assert!(near.read_up_to(4000, 1000, &cancel).unwrap() == all[4000..5000]);
        assert_eq!(source.reads.load(Relaxed), 1);
        near.release();
        assert_eq!(near.held_bytes(), 0);
        assert!(near.read_up_to(0, 512, &cancel).unwrap() == all[..512]);
    }

    #[test]
    fn a_large_file_is_read_in_large_pieces() {
        let all = bytes(12 << 20);
        let source = Counting::new(all.clone(), Reach::Share);
        let near = Near::new(&(source.clone() as Arc<dyn ByteSource>)).unwrap();
        let (mut file, _) = open(near.clone(), &Cancel::new());
        let mut got = Vec::new();
        file.read_to_end(&mut got).unwrap();
        assert!(got == all);
        assert!(source.reads.load(Relaxed) < 20);
        assert_eq!(source.read.load(Relaxed), all.len(), "nothing twice");
        assert!(near.held_bytes() <= (1 << 20) + PIECE as usize);
        // The directory at the end stays while everything else is read.
        let before = source.reads.load(Relaxed);
        for at in [11_900_000u64, 100, 12_000_000, 200] {
            near.read_up_to(at, 50, &Cancel::new()).unwrap();
        }
        assert!(source.reads.load(Relaxed) <= before + 3);
        near.rest();
        assert_eq!(near.held_bytes(), PIECE as usize);
    }

    #[test]
    fn what_has_blocks_of_its_own_stays_as_it_is() {
        let far = Counting::new(bytes(100_000), Reach::Remote) as Arc<dyn ByteSource>;
        assert!(Arc::ptr_eq(&Near::over(&far), &far));
        let memory: Arc<dyn ByteSource> = Arc::new(MemSource::new(bytes(10)));
        assert!(Arc::ptr_eq(&Near::over(&memory), &memory));
        let share = Counting::new(bytes(10), Reach::Share) as Arc<dyn ByteSource>;
        let near = Near::over(&share);
        assert!(!Arc::ptr_eq(&near, &share));
        assert!(Arc::ptr_eq(&Near::over(&near), &near), "once is enough");
        let cancel = Cancel::new();
        cancel.cancel();
        let error = near.read_up_to(0, 5, &cancel).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }
}
