//! Sources over any [`Backend`].

use std::{
    collections::HashMap,
    io::{self, Read},
    ops::Range,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Instant,
};

use bex_core::{Attrs, Backend, Backends, Entry, Location};
use bex_platform::give_way::{GivesWay, register};
use parking_lot::Mutex;

use super::{
    FileSource, LastRead, LetGo, for_read, interrupted,
    quiet::{QUIET, Rests, watch},
};
use crate::api::{ByteSource, Cancel, Fail, Identity, Reach};

/// Opens the bytes of one listed item. Blocks.
///
/// A file or folder that is only in the cloud is not touched: that is [`Fail::Blocked`]`("placeholder")`. The listing
/// says so, or the file itself once it is open, if it has gone there since. With `asked` the person has said that it may be read, downloaded, and read whole; the source then claims to be
/// [`Reach::Local`] so that no provider holds back.
pub fn open(
    backends: &Backends,
    blocks: &BlockCache,
    at: &Location,
    entry: &Entry,
    asked: bool,
) -> Result<Arc<dyn ByteSource>, Fail> {
    let backend = backends.for_location(at)?;
    // Before the folders: listing one that is only in the cloud asks the provider for it too.
    if entry.attrs.is_dehydrated() && !asked {
        return Err(Fail::Blocked("placeholder"));
    }
    if entry.kind.is_container() {
        return Ok(Arc::new(FolderSource {
            reach: blocks.reach(&backend, at, asked),
            backend,
            at: at.clone(),
        }));
    }
    if entry.attrs.contains(Attrs::APP_ALIAS) {
        return Err(Fail::Unsupported); // opening one fails: there is nothing in it
    }
    let reach = blocks.reach(&backend, at, asked);
    Ok(match at {
        Location::Local(path) if asked => Arc::new(FileSource::open(path.to_path_buf(), reach)?),
        Location::Local(path) => Arc::new(FileSource::open_unasked(path.to_path_buf(), reach)?),
        // An archive has to unpack everything before the part that is asked for, so asking for parts again and again
        // would never end.
        Location::Archive { .. } => {
            let kept = Arc::new(Spooled {
                state: Mutex::default(),
                held: AtomicUsize::new(0),
                last_read: LastRead::now(),
                let_go: LetGo::default(),
            });
            register(&kept);
            Arc::new(SpoolSource {
                backend,
                at: at.clone(),
                len: entry.size,
                reach,
                kept,
            })
        }
        _ => Arc::new(BlockSource {
            id: Arc::new(identity(at, entry)),
            backend,
            blocks: blocks.clone(),
            reach,
            read_to: AtomicU64::new(u64::MAX),
        }),
    })
}

/// Which file a listed item is. What tells its versions apart is the size and the time in the listing, and the name of
/// the version where the storage has one.
pub(crate) fn identity(at: &Location, entry: &Entry) -> Identity {
    Identity {
        location: at.clone(),
        len: entry.size,
        modified: entry.modified,
        version: entry
            .extra
            .as_ref()
            .and_then(|extra| extra.version.as_deref())
            .map(Arc::from),
    }
}

const BLOCK: u64 = 256 << 10;

/// Blocks to read beyond the one that is needed, once reading goes on in order.
const AHEAD: u64 = 4;

/// Blocks of remote files that were read lately, so that going back to a file or moving around in one costs no request.
/// Shared by all sources; clones are the same cache.
#[derive(Clone)]
pub struct BlockCache(Arc<Blocks>);

struct Blocks {
    limit: usize,
    kept: Mutex<Kept>,
    /// Whether a drive is a network share, by its root. Asking Windows takes a while.
    reach: Mutex<HashMap<Location, Reach>>,
}

#[derive(Default)]
struct Kept {
    blocks: HashMap<BlockKey, Block>,
    bytes: usize,
    tick: u64,
}

/// A file and the number of the block in it.
type BlockKey = (Arc<Identity>, u64);

struct Block {
    bytes: Arc<[u8]>,
    used: u64,
}

impl Default for BlockCache {
    fn default() -> Self {
        Self::new(32 << 20)
    }
}

impl BlockCache {
    /// A cache for this many bytes.
    pub fn new(limit: usize) -> Self {
        Self(Arc::new(Blocks {
            limit,
            kept: Mutex::default(),
            reach: Mutex::default(),
        }))
    }

    /// Forgets everything.
    pub fn clear(&self) {
        *self.0.kept.lock() = Kept::default();
    }

    fn get(&self, id: &Arc<Identity>, block: u64) -> Option<Arc<[u8]>> {
        let mut kept = self.0.kept.lock();
        kept.tick += 1;
        let now = kept.tick;
        let block = kept.blocks.get_mut(&(id.clone(), block))?;
        block.used = now;
        Some(block.bytes.clone())
    }

    fn put(&self, id: &Arc<Identity>, block: u64, bytes: Arc<[u8]>) {
        let mut kept = self.0.kept.lock();
        kept.tick += 1;
        let now = kept.tick;
        kept.bytes += bytes.len();
        let new = Block { bytes, used: now };
        if let Some(old) = kept.blocks.insert((id.clone(), block), new) {
            kept.bytes -= old.bytes.len();
        }
        while kept.bytes > self.0.limit {
            // At most a hundred or so blocks, and a request over the network for each: looking at all is nothing.
            let oldest = kept.blocks.iter().min_by_key(|(_, block)| block.used);
            let Some(key) = oldest.map(|(key, _)| key.clone()) else {
                break;
            };
            if let Some(old) = kept.blocks.remove(&key) {
                kept.bytes -= old.bytes.len();
            }
        }
    }

    fn reach(&self, backend: &Arc<dyn Backend>, at: &Location, asked: bool) -> Reach {
        if asked {
            return Reach::Local;
        }
        let far = match at {
            Location::Local(_) => Reach::Share,
            _ => Reach::Remote,
        };
        let Some(root) = root(at) else {
            return if backend.caps().remote {
                far
            } else {
                Reach::Local
            };
        };
        if let Some(known) = self.0.reach.lock().get(&root) {
            return *known;
        }
        let reach = if backend.caps().remote {
            far
        } else {
            Reach::Local
        };
        self.0.reach.lock().insert(root, reach);
        reach
    }
}

/// The drive or share that a place is on.
pub(crate) fn root(at: &Location) -> Option<Location> {
    match at {
        Location::Local(path) => Some(Location::Local(path.root())),
        Location::Archive { file, .. } => root(file),
        _ => None,
    }
}

/// A file behind a backend that reads ranges, over a network. Works in blocks of 256 KiB, keeps them in a
/// [`BlockCache`] and reads ahead when reading goes on in order.
pub struct BlockSource {
    id: Arc<Identity>,
    backend: Arc<dyn Backend>,
    blocks: BlockCache,
    reach: Reach,
    /// The block after the last one that was asked for. `u64::MAX` before the first.
    read_to: AtomicU64,
}

impl BlockSource {
    /// One request.
    fn request(&self, range: Range<u64>) -> io::Result<Box<dyn Read + Send>> {
        let at = &self.id.location;
        // The parts of a file come at different times. They must not be of different files.
        Ok(match &self.id.version {
            Some(version) => self.backend.open_version(at, version, Some(range)),
            None => self.backend.open_read(at, Some(range)),
        }?)
    }

    /// Gets blocks that aren't kept, in one request.
    fn fetch(&self, blocks: Range<u64>, cancel: &Cancel) -> io::Result<Arc<[u8]>> {
        let range = blocks.start * BLOCK..(blocks.end * BLOCK).min(self.id.len);
        let mut reader = self.request(range.clone())?;
        let mut first = None;
        for block in blocks {
            let size = (range.end - block * BLOCK).min(BLOCK) as usize;
            let mut bytes = vec![0; size];
            let mut done = 0;
            while done < size {
                if cancel.is_cancelled() {
                    return Err(interrupted());
                }
                match reader.read(&mut bytes[done..]) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(n) => done += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    // What was read ahead of what is needed is a bonus.
                    Err(_) if first.is_some() => break,
                    Err(e) => return Err(e),
                }
            }
            if done < size {
                break;
            }
            let bytes: Arc<[u8]> = bytes.into();
            self.blocks.put(&self.id, block, bytes.clone());
            first.get_or_insert(bytes);
        }
        first.ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }
}

impl ByteSource for BlockSource {
    fn len(&self) -> u64 {
        self.id.len
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        if offset >= self.id.len || buf.is_empty() {
            return Ok(0);
        }
        let block = offset / BLOCK;
        let before = self.read_to.swap(block + 1, Relaxed);
        let bytes = match self.blocks.get(&self.id, block) {
            Some(bytes) => bytes,
            None => {
                let mut end = block + 1;
                if before == block || buf.len() as u64 > BLOCK {
                    let last = self.id.len.div_ceil(BLOCK).min(block + 1 + AHEAD);
                    while end < last && self.blocks.get(&self.id, end).is_none() {
                        end += 1;
                    }
                }
                // Watched, so that a request that is under way ends when the preview isn't wanted any more.
                cancel.watch(|| self.fetch(block..end, cancel))?
            }
        };
        let from = (offset - block * BLOCK) as usize;
        let count = bytes.len().saturating_sub(from).min(buf.len());
        buf[..count].copy_from_slice(&bytes[from..from + count]);
        Ok(count)
    }

    fn read_apart(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        let end = offset.saturating_add(buf.len() as u64).min(self.id.len);
        if offset >= end {
            return Ok(0);
        }
        let buf = &mut buf[..(end - offset) as usize];
        cancel.watch(|| {
            let mut reader = self.request(offset..end)?;
            let mut done = 0;
            // To the end of the answer also when that is empty, or its connection can't be used again.
            loop {
                if cancel.is_cancelled() {
                    return Err(interrupted());
                }
                let mut past = [0];
                let rest = if done < buf.len() {
                    &mut buf[done..]
                } else {
                    &mut past[..]
                };
                match reader.read(rest) {
                    Ok(0) if done == buf.len() => return Ok(done),
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(n) => done = (done + n).min(buf.len()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        })
    }

    fn reach(&self) -> Reach {
        self.reach
    }
}

/// A file that can only be read from its start, such as one inside an archive. Keeps everything it has read.
pub struct SpoolSource {
    backend: Arc<dyn Backend>,
    at: Location,
    len: u64,
    reach: Reach,
    kept: Arc<Spooled>,
}

struct Spooled {
    state: Mutex<Spool>,
    /// Bytes in `state`, for whoever can't wait until a read is done.
    held: AtomicUsize,
    last_read: LastRead,
    let_go: LetGo,
}

impl Spooled {
    /// Closes the archive if somebody asked for that and nobody is reading. Whoever still reads comes here after it.
    fn close_if_asked(&self) {
        while self.let_go.asked() {
            let Some(mut state) = self.state.try_lock() else {
                return;
            };
            self.let_go.done();
            self.release(&mut state);
        }
    }

    fn release(&self, state: &mut Spool) -> bool {
        let Some(reader) = state.reader.take() else {
            return false;
        };
        // The archive is open through it. What was read stays; more starts from the beginning.
        drop(reader);
        if !state.ended {
            state.bytes = Vec::new();
            self.held.store(0, Relaxed);
        }
        true
    }
}

impl GivesWay for Spooled {
    /// Without a turn for opening it again: that can mean unpacking a lot, which no operation should wait for. The next
    /// attempt of the operation has better luck.
    fn give_way(&self, until: Instant) -> bool {
        let state = self.state.try_lock_until(until);
        state.is_some_and(|mut state| self.release(&mut state))
    }
}

impl Rests for Spooled {
    /// The archive is open for as long as the file in it has not been read to its end. Where that is far, reading on
    /// begins anew: an archive on a share that nobody else can replace would be worse.
    fn rest(&self, now: Instant) -> Option<Instant> {
        let Some(mut state) = self.state.try_lock() else {
            return Some(now + QUIET);
        };
        let at = self.last_read.rests_at();
        if state.reader.is_some() && at > now {
            return Some(at);
        }
        state.watched = false;
        self.release(&mut state);
        None
    }
}

#[derive(Default)]
struct Spool {
    reader: Option<Box<dyn Read + Send>>,
    bytes: Vec<u8>,
    ended: bool,
    /// Whether [`quiet`](super::quiet) will ask it to [`rest`](Rests::rest).
    watched: bool,
}

/// The most that is unpacked into memory for one preview.
const SPOOL_LIMIT: u64 = 128 << 20;

impl ByteSource for SpoolSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        let end = offset.saturating_add(buf.len() as u64).min(self.len);
        if offset >= end {
            return Ok(0);
        }
        if end > SPOOL_LIMIT {
            let error = bex_core::Error::other("too far into a packed file for a preview");
            return Err(error.into());
        }
        let read = self.read_kept(offset, end, buf, cancel);
        self.kept.close_if_asked();
        read
    }

    fn reach(&self) -> Reach {
        self.reach
    }

    fn release(&self) {
        self.kept.let_go.ask();
        self.kept.close_if_asked();
    }

    fn held_bytes(&self) -> usize {
        self.kept.held.load(Relaxed)
    }

    fn keeps_what_it_reads(&self) -> bool {
        true
    }
}

impl SpoolSource {
    /// Reads on until `end` is there.
    fn read_kept(
        &self,
        offset: u64,
        end: u64,
        buf: &mut [u8],
        cancel: &Cancel,
    ) -> io::Result<usize> {
        let mut state = self.kept.state.lock();
        let Spool {
            reader,
            bytes,
            ended,
            watched,
        } = &mut *state;
        while (bytes.len() as u64) < end && !*ended {
            if cancel.is_cancelled() {
                return Err(interrupted());
            }
            if reader.is_none() {
                *reader = Some(cancel.watch(|| self.backend.open_read(&self.at, None))?);
                if !std::mem::replace(watched, true) {
                    watch(&self.kept);
                }
            }
            let Some(reader) = reader else { break };
            let start = bytes.len();
            bytes.resize(start + (64 << 10), 0);
            let read = match cancel.watch(|| reader.read(&mut bytes[start..])) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    bytes.truncate(start);
                    continue;
                }
                other => other,
            };
            bytes.truncate(start + *read.as_ref().unwrap_or(&0));
            self.kept.held.store(bytes.capacity(), Relaxed);
            *ended = read.map_err(for_read)? == 0;
        }
        if *ended && reader.take().is_some() {
            bytes.shrink_to_fit(); // it grew by doubling
            self.kept.held.store(bytes.capacity(), Relaxed);
        }
        self.kept.last_read.touch();
        let from = (offset as usize).min(bytes.len());
        let count = (bytes.len() - from).min(buf.len());
        buf[..count].copy_from_slice(&bytes[from..from + count]);
        Ok(count)
    }
}

/// A folder. It has no bytes; [`folder`](ByteSource::folder) says how to list it.
pub struct FolderSource {
    /// Lists it.
    pub backend: Arc<dyn Backend>,
    /// Where it is.
    pub at: Location,
    /// How far away it is.
    pub reach: Reach,
}

impl ByteSource for FolderSource {
    fn len(&self) -> u64 {
        0
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, _: u64, _: &mut [u8], _: &Cancel) -> io::Result<usize> {
        Ok(0)
    }

    fn reach(&self) -> Reach {
        self.reach
    }

    fn folder(&self) -> Option<(&Arc<dyn Backend>, &Location)> {
        Some((&self.backend, &self.at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::{
        Caps, Kind,
        location::Scheme,
        testing::{MemBackend, Op},
    };

    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    fn remote(at: &Location, content: &[u8]) -> (MemBackend, Backends) {
        let store = MemBackend::new();
        store.set_caps(Caps {
            remote: true,
            ..Caps::default()
        });
        if let Some(parent) = at.parent() {
            store.add_dir(&parent);
        }
        store.add_file(at, content);
        let backends = Backends::new();
        for scheme in [Scheme::S3, Scheme::Archive, Scheme::Local] {
            let store = store.clone();
            backends.register(scheme, move |_, _| Ok(Arc::new(store.clone())));
        }
        (store, backends)
    }

    fn place(text: &str) -> Location {
        bex_core::testing::at(text)
    }

    #[test]
    fn reads_only_the_blocks_it_needs() {
        let at = place("s3://bucket/a.bin");
        let content = bytes(3_000_000);
        let (store, backends) = remote(&at, &content);
        let entry = store.stat(&at).unwrap();
        let blocks = BlockCache::default();
        let source = open(&backends, &blocks, &at, &entry, false).unwrap();
        let cancel = Cancel::new();
        assert_eq!(source.reach(), Reach::Remote);
        assert_eq!(store.calls(Op::OpenRead), 0);

        assert_eq!(
            source.read_up_to(10, 1000, &cancel).unwrap(),
            content[10..1010]
        );
        // The end, as for a zip's directory. A far jump reads nothing ahead.
        assert_eq!(
            source.read_up_to(2_999_000, 5000, &cancel).unwrap(),
            content[2_999_000..]
        );
        assert_eq!(store.calls(Op::OpenRead), 2);
        assert_eq!(source.read_up_to(0, 100, &cancel).unwrap(), content[..100]);
        assert_eq!(store.calls(Op::OpenRead), 2);

        // All of it, in order: 12 blocks in a few requests, two of them kept from before.
        let all = source.read_up_to(0, usize::MAX, &cancel).unwrap();
        assert!(all == content);
        assert!(
            store.calls(Op::OpenRead) <= 5,
            "{}",
            store.calls(Op::OpenRead)
        );

        // Another source for the same file, and nothing is asked again.
        let calls = store.calls(Op::OpenRead);
        let again = open(&backends, &blocks, &at, &entry, false).unwrap();
        assert!(again.read_up_to(0, usize::MAX, &cancel).unwrap() == content);
        assert_eq!(store.calls(Op::OpenRead), calls);
    }

    #[test]
    fn the_cache_forgets_the_oldest() {
        let at = place("s3://bucket/a.bin");
        let content = bytes(2 << 20);
        let (store, backends) = remote(&at, &content);
        let entry = store.stat(&at).unwrap();
        let blocks = BlockCache::new(600 << 10);
        let source = open(&backends, &blocks, &at, &entry, false).unwrap();
        let cancel = Cancel::new();
        assert!(source.read_up_to(0, usize::MAX, &cancel).unwrap() == content);
        assert!(blocks.0.kept.lock().bytes <= 600 << 10);
        let calls = store.calls(Op::OpenRead);
        source.read_up_to(0, 10, &cancel).unwrap();
        assert_eq!(store.calls(Op::OpenRead), calls + 1);
    }

    #[test]
    fn packed_files_are_read_once() {
        let at = place(r"C:\a.zip\inner.bin");
        assert!(matches!(at, Location::Archive { .. }));
        let content = bytes(500_000);
        let (store, backends) = remote(&at, &content);
        let entry = Entry::file("inner.bin", content.len() as u64);
        let source = open(&backends, &BlockCache::default(), &at, &entry, false).unwrap();
        let cancel = Cancel::new();
        for offset in [400_000u64, 0, 499_990, 100] {
            let got = source.read_up_to(offset, 1000, &cancel).unwrap();
            let end = (offset as usize + 1000).min(content.len());
            assert!(got == content[offset as usize..end]);
        }
        assert_eq!(store.calls(Op::OpenRead), 1);
        // The cache has to know about them.
        assert!(source.keeps_what_it_reads());
        assert!(source.held_bytes() >= 499_990);
        source.release();
        assert_eq!(source.read_up_to(10, 5, &cancel).unwrap(), content[10..15]);
    }

    #[test]
    fn an_archive_is_closed_when_nobody_reads_on() {
        let at = place(r"C:\a.zip\inner.bin");
        let content = bytes(500_000);
        let (store, _) = remote(&at, &content);
        let kept = Arc::new(Spooled {
            state: Mutex::default(),
            held: AtomicUsize::new(0),
            last_read: LastRead::now(),
            let_go: LetGo::default(),
        });
        let source = SpoolSource {
            backend: Arc::new(store.clone()),
            at,
            len: content.len() as u64,
            reach: Reach::Remote,
            kept: kept.clone(),
        };
        let read = || source.read_up_to(100, 10, &Cancel::new()).unwrap();
        for opened in 1..3 {
            assert_eq!(read(), content[100..110]);
            assert_eq!(store.calls(Op::OpenRead), opened);
            assert!(kept.rest(Instant::now()).is_some());
            assert!(kept.state.lock().reader.is_some());
            assert!(kept.rest(Instant::now() + QUIET).is_none());
            assert!(kept.state.lock().reader.is_none());
        }
    }

    /// Unpacking goes on for as long as the server lets it wait.
    #[test]
    fn letting_go_of_an_archive_does_not_wait_for_a_read() {
        let at = place(r"C:\a.zip\inner.bin");
        let content = bytes(500_000);
        let (store, _) = remote(&at, &content);
        let kept = Arc::new(Spooled {
            state: Mutex::default(),
            held: AtomicUsize::new(0),
            last_read: LastRead::now(),
            let_go: LetGo::default(),
        });
        let source = Arc::new(SpoolSource {
            backend: Arc::new(store),
            at,
            len: content.len() as u64,
            reach: Reach::Remote,
            kept: kept.clone(),
        });
        let reading = kept.state.lock();
        let (done, is_done) = std::sync::mpsc::channel();
        let its = source.clone();
        std::thread::spawn(move || {
            its.release();
            let _ = done.send(());
        });
        assert!(is_done.recv_timeout(QUIET * 2).is_ok());
        drop(reading);
        let read = || source.read_up_to(100, 10, &Cancel::new()).unwrap();
        assert_eq!(read(), content[100..110]);
        assert!(kept.state.lock().reader.is_none());
        assert_eq!(read(), content[100..110]);
        assert!(kept.state.lock().reader.is_some());
    }

    #[test]
    fn parts_are_of_one_version() {
        let at = place("s3://bucket/a.bin");
        let content = bytes(3_000_000);
        let (store, backends) = remote(&at, &content);
        let mut entry = store.stat(&at).unwrap();
        entry.extra = Some(Arc::new(bex_core::entry::Extra {
            version: Some("an older one".into()),
            ..Default::default()
        }));
        assert_eq!(
            identity(&at, &entry).version.as_deref(),
            Some("an older one")
        );
        let source = open(&backends, &BlockCache::default(), &at, &entry, false).unwrap();
        // What the store has now isn't what was listed, so nothing of it is shown as that.
        let mixed = source.read_up_to(0, 10, &Cancel::new());
        assert!(matches!(mixed.map_err(Fail::from), Err(Fail::Io(_))));
    }

    #[test]
    fn placeholders_are_not_touched() {
        let at = place(r"C:\cloud\photo.jpg");
        let (store, backends) = remote(&at, b"x");
        let mut entry = store.stat(&at).unwrap();
        entry.attrs = Attrs::from_windows(0x40_0020, 0);
        let blocks = BlockCache::default();
        let refused = open(&backends, &blocks, &at, &entry, false);
        assert!(matches!(refused, Err(Fail::Blocked("placeholder"))));
        entry.kind = Kind::Folder;
        let refused = open(&backends, &blocks, &at, &entry, false);
        assert!(matches!(refused, Err(Fail::Blocked("placeholder"))));
        assert!(open(&backends, &blocks, &at, &entry, true).is_ok());
        assert_eq!(store.calls(Op::OpenRead), 0);
    }
}
