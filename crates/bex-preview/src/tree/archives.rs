//! Lists of what is in an archive, without unpacking it.

use std::{
    io::{self, BufRead, BufReader, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use bex_core::Time;
use parking_lot::Mutex;

use super::{About, Builder, names::Legacy};
use crate::{
    api::{ByteSource, Cancel, Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier},
    source::{MemSource, WindowReader},
    text::Texts,
};

/// Zip, 7z and tar, the latter also compressed. A single compressed file, such as an old log, is shown as what it is.
pub struct Archives;

/// Compressed tars have no list: it comes out bit by bit while everything is unpacked. That ends here.
const MOST_UNPACKED: u64 = 256 << 20;

/// What listing a compressed tar may take before it stops with what it has found.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
    /// Bytes of the file itself.
    read: u64,
    time: Duration,
}

impl Limits {
    /// One click must not fetch a large file over the network. Who asked for the file with "Preview anyway" gets the
    /// limits of this PC, because its source then says that it is [`Reach::Local`].
    fn of(reach: Reach, len: u64) -> Self {
        /// Nothing comes out of a zstd file before its window is full, and that is 8 MB at the highest usual level.
        const READ_FAR: u64 = 16 << 20;
        const LONG: Duration = Duration::from_secs(5);
        match reach {
            Reach::Local => Self {
                read: u64::MAX,
                time: LONG,
            },
            Reach::Share => Self {
                read: READ_FAR,
                // All of a small file may be read, so what takes long then is this PC at unpacking it.
                time: if len <= READ_FAR {
                    LONG
                } else {
                    Duration::from_secs(1)
                },
            },
            // Every request to a server takes its time, so with less there would often be next to nothing to see.
            Reach::Remote | Reach::CloudPlaceholder => Self {
                read: READ_FAR,
                time: LONG,
            },
        }
    }
}

/// A compressed tar on a share that is no larger is listed as soon as the selection rests. Larger ones wait longer.
const SMALL: u64 = 4 << 20;

/// How much of a single compressed file is shown as text.
const MOST_TEXT: u64 = 4 << 20;

impl Provider for Archives {
    fn name(&self) -> &'static str {
        "archive"
    }

    fn handles(&self, kind: FileKind) -> bool {
        use FileKind::*;
        matches!(kind, Zip | SevenZ | Tar | CompressedTar)
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        let far = req.source.reach() == Reach::Remote;
        (tier == Tier::Full).then_some(match req.kind {
            // A list at the end of the file.
            FileKind::Zip | FileKind::SevenZ if !far => Cost::Fast,
            FileKind::Tar | FileKind::CompressedTar if far => Cost::Heavy,
            FileKind::CompressedTar
                if req.source.reach() == Reach::Share && req.source.len() > SMALL =>
            {
                Cost::Heavy
            }
            _ => Cost::Slow,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        match req.kind {
            FileKind::Zip => zip(req, emit),
            FileKind::SevenZ => seven_z(req, emit),
            FileKind::Tar => {
                let enough = Arc::new(AtomicU64::new(0));
                let limits = Limits::of(req.source.reach(), req.source.len());
                let source: Arc<dyn ByteSource> = match req.source.reach() {
                    Reach::Share => Arc::new(Rationed {
                        source: req.source.clone(),
                        left: AtomicU64::new(limits.read),
                        enough: enough.clone(),
                        steps: Some(Steps::default()),
                    }),
                    Reach::Remote => {
                        Arc::new(Requests::new(req.source.clone(), limits, enough.clone()))
                    }
                    _ => req.source.clone(),
                };
                let reader = WindowReader::new(source, req.cancel.clone()).without_gaps();
                let mut archive = tar::Archive::new(reader);
                let entries = archive.entries_with_seek()?;
                tar(entries, req, emit, &|| enough.load(Relaxed) == u64::MAX)
            }
            _ => compressed(req, emit),
        }
    }
}

fn io_fail(error: io::Error, cancel: &Cancel) -> Fail {
    if cancel.is_cancelled() {
        return Fail::Cancelled;
    }
    match error.kind() {
        // What parsers say about content that makes no sense.
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            Fail::Damaged
        }
        _ => match Fail::from(error) {
            Fail::Io(e) if e.raw_os_error().is_none() && e.get_ref().is_some() => Fail::Damaged,
            other => other,
        },
    }
}

fn zip(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    use zip::result::ZipError;
    let fail = |e: ZipError| match e {
        ZipError::Io(e) => io_fail(e, &req.cancel),
        _ if req.cancel.is_cancelled() => Fail::Cancelled,
        other => {
            log::debug!("{}: {other}", req.name);
            Fail::Damaged
        }
    };
    let reader = WindowReader::new(req.source.clone(), req.cancel.clone());
    let archive = zip::ZipArchive::new(reader).map_err(fail)?;
    // Only what the list at the end says. Looking at each file's own header would read all over the archive.
    let entries = || (0..archive.len()).filter_map(|i| archive.by_index_data(i).ok());
    let old = entries().map(|e| e.name_raw().to_vec());
    let old: Vec<Vec<u8>> = old
        .filter(|name| std::str::from_utf8(name).is_err())
        .take(2000)
        .collect();
    let legacy = Legacy::guess(old.iter().map(Vec::as_slice));
    let mut tree = Builder::default();
    for (at, entry) in entries().enumerate() {
        if at % 1024 == 0 {
            req.cancel.check()?;
        }
        let raw = entry.name_raw();
        let name = match std::str::from_utf8(raw) {
            Ok(name) => name.to_owned(),
            Err(_) => legacy.decode(raw),
        };
        let folder = name.ends_with(['/', '\\']);
        tree.totals.encrypted |= entry.encrypted();
        let about = About {
            folder,
            size: if folder { 0 } else { entry.size() },
            packed: (!folder).then(|| entry.compressed_size()),
            modified: entry.last_modified().map_or(Time::UNKNOWN, dos_time),
            ..About::default()
        };
        tree.add_path(&name, about);
    }
    tree.totals.same_paths = archive.has_duplicate_names();
    emit(Content::Tree(Arc::new(tree.snapshot(true))));
    Ok(())
}

/// Zip keeps the time that the clock on the wall showed.
fn dos_time(at: zip::DateTime) -> Time {
    let parts = (
        at.year(),
        at.month(),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
    );
    #[cfg(windows)]
    let time = crate::win::time::from_local(parts);
    #[cfg(not(windows))]
    let time = from_utc(parts);
    time
}

/// Seconds since 1970 for a date and time in UTC.
#[cfg(not(windows))]
fn from_utc((year, month, day, hour, minute, second): (u16, u8, u8, u8, u8, u8)) -> Time {
    // Counts in years that start on 1 March, like `bex_core::entry::civil_from_days` the other way round.
    let (y, m) = if month <= 2 {
        (i64::from(year) - 1, i64::from(month) + 9)
    } else {
        (i64::from(year), i64::from(month) - 3)
    };
    let days =
        365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + i64::from(day) - 1 - 719_468;
    let seconds = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    Time::from_unix(days * 86_400 + seconds, 0)
}

fn seven_z(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    use sevenz_rust2::{Archive, Error, Password};
    let password = match &req.password {
        Some(password) => Password::from(&**password),
        None => Password::empty(),
    };
    let mut reader = WindowReader::new(req.source.clone(), req.cancel.clone());
    // 256 MB is enough to unpack the list of any archive that is worth listing.
    let archive = Archive::read_with_memory_limit(&mut reader, &password, 256 << 10).map_err(
        |e| match e {
            _ if req.cancel.is_cancelled() => Fail::Cancelled,
            Error::PasswordRequired | Error::MaybeBadPassword(_) => Fail::Encrypted,
            // With the wrong password the list unpacks to nonsense.
            _ if req.password.is_some() => Fail::Encrypted,
            Error::Io(e, _) => io_fail(e, &req.cancel),
            Error::MaxMemLimited { .. } => Fail::Blocked("limit"),
            other => {
                log::debug!("{}: {other}", req.name);
                Fail::Damaged
            }
        },
    )?;
    let mut tree = Builder::default();
    for (at, file) in archive.files.iter().enumerate() {
        if at % 1024 == 0 {
            req.cancel.check()?;
        }
        if file.is_anti_item {
            continue;
        }
        tree.totals.encrypted |= archive.is_file_encrypted(at);
        let modified = u64::from(file.last_modified_date);
        let about = About {
            folder: file.is_directory,
            size: file.size,
            // In a solid archive only the first file of a block has one, for the whole block.
            packed: None,
            modified: if file.has_last_modified_date {
                Time::from_filetime(i64::try_from(modified).unwrap_or(0))
            } else {
                Time::UNKNOWN
            },
            ..About::default()
        };
        tree.add_path(&file.name, about);
    }
    tree.totals.packed = Some(req.source.len());
    emit(Content::Tree(Arc::new(tree.snapshot(true))));
    Ok(())
}

/// Lists a tar, sending what there is now and then. `stop` says that it has been long enough.
fn tar<'a, R: Read + 'a>(
    entries: tar::Entries<'a, R>,
    req: &Request,
    emit: &mut dyn FnMut(Content),
    stop: &dyn Fn() -> bool,
) -> Result<(), Fail> {
    let mut tree = Builder {
        slash_only: true,
        ..Builder::default()
    };
    let mut told = Instant::now();
    let mut pause = Duration::from_millis(50);
    for entry in entries {
        req.cancel.check()?;
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) if stop() && !tree.nodes.is_empty() => {
                tree.totals.cut = true;
                break;
            }
            // Broken half way: show what came before.
            Err(e) if !tree.nodes.is_empty() => {
                log::debug!("{}: {e}", req.name);
                req.cancel.check()?;
                tree.totals.cut = true;
                break;
            }
            Err(e) => return Err(nothing_yet(e, req, stop())),
        };
        let kind = entry.header().entry_type();
        let about = About {
            folder: kind.is_dir(),
            size: entry.size(),
            packed: None,
            modified: entry.header().mtime().map_or(Time::UNKNOWN, |s| {
                Time::from_unix(i64::try_from(s).unwrap_or(0), 0)
            }),
            ..About::default()
        };
        tree.add_path(&String::from_utf8_lossy(&entry.path_bytes()), about);
        if stop() {
            tree.totals.cut = true;
            break;
        }
        // The first items soon, then less and less often: sorting them all takes longer and longer.
        if told.elapsed() > pause {
            emit(Content::Tree(Arc::new(tree.snapshot(false))));
            told = Instant::now();
            pause = (pause * 2).min(Duration::from_secs(1));
        }
    }
    tree.totals.packed = Some(req.source.len());
    emit(Content::Tree(Arc::new(tree.snapshot(true))));
    Ok(())
}

/// Why there is nothing to show at all. A file that stopped at the limit is not damaged: more of it has to be read, and
/// then a person is asked first.
fn nothing_yet(error: io::Error, req: &Request, stopped: bool) -> Fail {
    if stopped && !req.cancel.is_cancelled() && req.source.reach() != Reach::Local {
        return Fail::TooLarge(req.source.len());
    }
    io_fail(error, &req.cancel)
}

/// Reads no more than so many bytes of a source, whatever the decoder makes of them.
struct Rationed {
    source: Arc<dyn ByteSource>,
    left: AtomicU64,
    /// Becomes `u64::MAX` when somebody wants more than that. See [`Limited::read`].
    enough: Arc<AtomicU64>,
    /// For a tar that isn't compressed.
    steps: Option<Steps>,
}

/// How much to read of a plain tar at a time. There one header after the other is read, and what is between them is
/// skipped. After a long skip only the next header is read and not a whole window. Some tars have an extra header before
/// each, for its times or a long name: so what follows directly grows step by step and not at once.
struct Steps {
    /// Where the last read began and ended.
    start: AtomicU64,
    end: AtomicU64,
    most: AtomicU64,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            start: AtomicU64::new(0),
            end: AtomicU64::new(0),
            most: AtomicU64::new(WINDOW),
        }
    }
}

impl Steps {
    /// The most that a read there may bring.
    fn at(&self, offset: u64) -> u64 {
        let start = self.start.swap(offset, Relaxed);
        let skipped = offset != self.end.load(Relaxed) && offset.abs_diff(start) > WINDOW;
        let most = if skipped {
            1024
        } else {
            self.most.load(Relaxed).saturating_mul(2)
        };
        self.most.store(most, Relaxed);
        most
    }
}

/// As much as [`WindowReader`] reads after a jump.
const WINDOW: u64 = 16 << 10;

impl ByteSource for Rationed {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn local_path(&self) -> Option<&Path> {
        self.source.local_path()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        let left = self.left.load(Relaxed);
        if left == 0 && !buf.is_empty() && offset < self.len() {
            self.enough.store(u64::MAX, Relaxed);
            return Err(io::Error::other("enough"));
        }
        let step = self.steps.as_ref().map_or(u64::MAX, |s| s.at(offset));
        let most = usize::try_from(left.min(step)).unwrap_or(usize::MAX);
        let most = most.min(buf.len());
        let count = self.source.read_at(offset, &mut buf[..most], cancel)?;
        self.left.store(left - count as u64, Relaxed);
        if let Some(steps) = &self.steps {
            steps.end.store(offset + count as u64, Relaxed);
        }
        Ok(count)
    }

    fn reach(&self) -> Reach {
        self.source.reach()
    }
}

/// Reads the headers of a plain tar on a server that is asked for one part after the other: S3. What was fetched last is
/// kept, and a header that is not in it costs a request.
///
/// Such a request brings only that header, or so much that the next ones are in it as well. A quick server gets many small
/// requests, and no more is fetched than the headers. From one that takes longer to answer they would show fewer files
/// within the time than large ones do within the bytes.
struct Requests {
    source: Arc<dyn ByteSource>,
    limits: Limits,
    since: Instant,
    /// Becomes `u64::MAX` when somebody wants more than the limits allow. See [`Limited::read`].
    enough: Arc<AtomicU64>,
    now: Mutex<Fetched>,
}

#[derive(Default)]
struct Fetched {
    bytes: Vec<u8>,
    start: u64,
    /// Where somebody read last. From there to the next header is about one file.
    asked: u64,
    /// How much the last request was for.
    most: u64,
    /// Bytes fetched in all.
    total: u64,
    /// Requests for one header so far, and how long the server takes for one, about.
    small: u32,
    answer: Duration,
}

impl Requests {
    const HEADER: u64 = 1 << 10;
    /// Many headers of small files at once.
    const WIDE: u64 = 256 << 10;

    fn new(source: Arc<dyn ByteSource>, limits: Limits, enough: Arc<AtomicU64>) -> Self {
        Self {
            source,
            limits,
            since: Instant::now(),
            enough,
            now: Mutex::default(),
        }
    }

    /// Whether requests for one header each get further than wide ones, with a file of this size after each header: these
    /// take the time that there is, and those the bytes.
    fn one_by_one(&self, answer: Duration, file: u64) -> bool {
        file > WINDOW
            && answer.as_secs_f64() * self.limits.read as f64
                <= file as f64 * self.limits.time.as_secs_f64()
    }
}

impl ByteSource for Requests {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        if buf.is_empty() || offset >= self.len() {
            return Ok(0);
        }
        let mut guard = self.now.lock();
        let now = &mut *guard;
        let file = offset.saturating_sub(now.asked);
        now.asked = offset;
        let end = now.start + now.bytes.len() as u64;
        if !(now.start..end).contains(&offset) {
            if now.total >= self.limits.read || self.since.elapsed() > self.limits.time {
                log::debug!(
                    "enough of a tar on a server: {} bytes in {:?}, {:?} for each of {} headers",
                    now.total,
                    self.since.elapsed(),
                    now.answer,
                    now.small
                );
                self.enough.store(u64::MAX, Relaxed);
                return Err(io::Error::other("enough"));
            }
            let first = now.total == 0;
            // A few in any case: one slow answer says little.
            let answer = if now.small < 8 {
                Duration::ZERO
            } else {
                now.answer
            };
            let small = !first && offset != end && self.one_by_one(answer, file);
            now.most = if small {
                Self::HEADER
            } else if first || offset != end {
                Self::WIDE
            } else {
                // An extra header, or small files that lie next to each other.
                (now.most * 2).min(1 << 20)
            };
            let most = now.most.min(self.limits.read - now.total);
            let mut bytes = vec![0; most.min(self.len() - offset) as usize];
            let asked = Instant::now();
            let count = if first {
                // The start is in memory already: the file's kind was told from it.
                self.source.read_at(offset, &mut bytes, cancel)?
            } else {
                self.source.read_apart(offset, &mut bytes, cancel)?
            };
            if small {
                let took = asked.elapsed();
                now.small += 1;
                now.answer = match now.small {
                    1 => Duration::ZERO, // with this one the connection may have been made
                    2 => took,
                    _ => (now.answer * 7 + took) / 8,
                };
            }
            bytes.truncate(count);
            now.total += count as u64;
            (now.bytes, now.start) = (bytes, offset);
        }
        let there = &now.bytes[(offset - now.start) as usize..];
        let count = there.len().min(buf.len());
        buf[..count].copy_from_slice(&there[..count]);
        Ok(count)
    }

    fn reach(&self) -> Reach {
        self.source.reach()
    }
}

/// Unpacks as it is read, and says when it has done enough.
struct Limited<R> {
    inner: R,
    /// Bytes unpacked, and `u64::MAX` once a limit was reached.
    read: Arc<AtomicU64>,
    start: Instant,
    longest: Duration,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read.load(Relaxed) > MOST_UNPACKED || self.start.elapsed() > self.longest {
            self.read.store(u64::MAX, Relaxed);
            return Err(io::Error::other("enough"));
        }
        let count = self.inner.read(buf)?;
        self.read.fetch_add(count as u64, Relaxed);
        Ok(count)
    }
}

/// The text of a gzip file, which may have several parts. What stands after the last one is no error: some programs fill
/// their files up with zeros. `None` only while it goes on to the next part.
struct Gzip<R>(Option<flate2::bufread::GzDecoder<R>>);

impl<R: BufRead> Read for Gzip<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while let Some(part) = &mut self.0 {
            let count = part.read(buf)?;
            if count > 0 || buf.is_empty() || part.get_mut().fill_buf()?.first() != Some(&0x1F) {
                return Ok(count);
            }
            let next = self.0.take().map(|part| part.into_inner());
            self.0 = next.map(flate2::bufread::GzDecoder::new);
        }
        Ok(0)
    }
}

fn unpacker(source: &Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Box<dyn Read>, Fail> {
    let mut reader = WindowReader::new(source.clone(), cancel.clone());
    let start = reader.fill_buf()?;
    Ok(if start.starts_with(b"\x1F\x8B") {
        Box::new(Gzip(Some(flate2::bufread::GzDecoder::new(reader))))
    } else if start.starts_with(b"BZh") {
        Box::new(bzip2::bufread::MultiBzDecoder::new(reader))
    } else if start.starts_with(b"\xFD7zXZ\0") {
        Box::new(lzma_rust2::XzReader::new_mem_limit(reader, true, 256 << 10))
    } else if start.starts_with(b"\x28\xB5\x2F\xFD") {
        let decoder =
            ruzstd::decoding::StreamingDecoder::new_with_max_window_size(reader, 128 << 20);
        Box::new(decoder.map_err(|e| {
            log::debug!("zstd: {e}");
            Fail::Damaged
        })?)
    } else {
        return Err(Fail::Damaged);
    })
}

fn compressed(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    let count = Arc::new(AtomicU64::new(0));
    let limits = Limits::of(req.source.reach(), req.source.len());
    let source: Arc<dyn ByteSource> = Arc::new(Rationed {
        source: req.source.clone(),
        left: AtomicU64::new(limits.read),
        enough: count.clone(),
        steps: None,
    });
    let stop = || count.load(Relaxed) == u64::MAX;
    let mut reader = BufReader::with_capacity(
        64 << 10,
        Limited {
            inner: unpacker(&source, &req.cancel)?,
            read: count.clone(),
            start: Instant::now(),
            longest: limits.time,
        },
    );
    let mut head = Vec::new();
    // `by_ref` and `take`, because one read may return any part of it.
    (&mut reader)
        .take(1024)
        .read_to_end(&mut head)
        .map_err(|e| nothing_yet(e, req, stop()))?;
    if is_tar(&head) {
        let mut archive = tar::Archive::new(io::Cursor::new(head).chain(reader));
        let entries = archive.entries()?;
        return tar(entries, req, emit, &stop);
    }
    // One compressed file. Its name is the archive's without the last part.
    let name: Arc<str> = req
        .name
        .rsplit_once('.')
        .map_or(&*req.name, |(name, _)| name)
        .into();
    let mut bytes = head;
    let rest = (&mut reader).take(MOST_TEXT).read_to_end(&mut bytes);
    let more = match rest {
        Err(e) if bytes.len() < 2048 => return Err(nothing_yet(e, req, stop())),
        Err(e) => Err(e),
        Ok(_) => reader.read(&mut [0]),
    };
    let whole = matches!(more, Ok(0));
    req.cancel.check()?;
    let size = whole.then_some(bytes.len() as u64);
    let kind = match FileKind::of(&name, &bytes[..bytes.len().min(4096)]) {
        kind if Texts.handles(kind) => kind,
        _ => FileKind::Unknown,
    };
    let inside = Request {
        source: Arc::new(match more {
            Ok(0) => MemSource::new(bytes),
            Err(_) if !stop() => MemSource::readable_part(bytes),
            _ => MemSource::first_part(bytes),
        }),
        kind,
        name: name.clone(),
        ..req.clone()
    };
    match Texts.load(Tier::Full, &inside, emit) {
        Err(Fail::Unsupported) => {
            let mut tree = Builder::default();
            let about = About {
                size: size.unwrap_or(0),
                size_unknown: size.is_none(),
                packed: Some(req.source.len()),
                ..About::default()
            };
            tree.add_path(&name, about);
            emit(Content::Tree(Arc::new(tree.snapshot(true))));
            Ok(())
        }
        other => other,
    }
}

/// Whether bytes start with the header of a tar entry: its checksum is right.
fn is_tar(head: &[u8]) -> bool {
    let Some(header) = head.get(..512) else {
        return false;
    };
    let digits = String::from_utf8_lossy(&header[148..156]);
    let digits = digits.trim_matches(|c: char| c == '\0' || c == ' ');
    let Ok(sum) = u32::from_str_radix(digits, 8) else {
        return false;
    };
    let own = header.iter().enumerate();
    let own = own.map(|(at, b)| u32::from(if (148..156).contains(&at) { b' ' } else { *b }));
    sum == own.sum::<u32>() && header[0] != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Cut, TreeDoc},
        testing::{request, request_for},
        tree::draw,
    };
    use std::io::{Cursor, Write};

    fn load(bytes: Vec<u8>, name: &str) -> Result<Vec<Content>, Fail> {
        let req = request(bytes, name, (100, 100));
        assert!(Archives.handles(req.kind), "{:?}", req.kind);
        let mut got = Vec::new();
        Archives.load(Tier::Full, &req, &mut |content| got.push(content))?;
        Ok(got)
    }

    fn tree(bytes: Vec<u8>, name: &str) -> Arc<dyn TreeDoc> {
        match load(bytes, name).unwrap().pop() {
            Some(Content::Tree(tree)) => tree,
            other => panic!("{other:?}"),
        }
    }

    fn sample_tar() -> Vec<u8> {
        let mut out = tar::Builder::new(Vec::new());
        for (path, size) in [("top/a.txt", 5), ("top/sub/b.bin", 3000), ("c", 0)] {
            let mut header = tar::Header::new_gnu();
            header.set_size(size);
            header.set_mtime(1_700_000_000);
            header.set_cksum();
            let content = vec![1; size as usize];
            out.append_data(&mut header, path, content.as_slice())
                .unwrap();
        }
        out.into_inner().unwrap()
    }

    const TAR_TREE: [&str; 5] = [
        "top/ 3005",
        "top/sub/ 3000",
        "top/sub/b.bin 3000",
        "top/a.txt 5",
        "c 0",
    ];

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        out.write_all(bytes).unwrap();
        out.finish().unwrap()
    }

    #[test]
    fn zips() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::from_date_and_time(2024, 2, 29, 12, 30, 0).unwrap());
        for name in ["docs/one.txt", "docs/שתיים.txt", "z"] {
            zip.start_file(name, options).unwrap();
            zip.write_all(&[b'x'; 1000]).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let doc = tree(bytes.clone(), "a.zip");
        assert_eq!(
            draw(&*doc),
            [
                "docs/ 2000",
                "docs/one.txt 1000",
                "docs/שתיים.txt 1000",
                "z 1000"
            ]
        );
        let summary = doc.summary();
        assert_eq!(summary.size, 3000);
        assert!(summary.packed.unwrap() < 200 && !summary.encrypted);
        if cfg!(not(windows)) {
            let z = doc.children(None)[1].modified;
            assert_eq!(format!("{z:?}"), "2024-02-29T12:30:00Z");
        }
        // Without its end there is no list.
        assert!(matches!(
            load(bytes[..bytes.len() - 60].to_vec(), "a.zip"),
            Err(Fail::Damaged)
        ));
    }

    #[test]
    fn a_zip_says_that_a_path_is_in_it_twice() {
        // The writer refuses the same name twice, so the second one gets it afterwards.
        let zip = |second: &str| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for name in ["one.txt", second] {
                let options = zip::write::SimpleFileOptions::default();
                zip.start_file(name, options).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let bytes = zip("two.txt");
        assert!(!tree(bytes.clone(), "a.zip").summary().same_paths);
        let mut same = bytes;
        while let Some(at) = same.windows(7).position(|name| name == b"two.txt") {
            same[at..at + 7].copy_from_slice(b"one.txt");
        }
        let doc = tree(same, "a.zip");
        assert!(doc.summary().same_paths);
        assert_eq!(doc.children(None).len(), 1);
    }

    /// As `bex-archive` reads it, or a path would lead to another file.
    #[test]
    fn a_backslash_in_a_tar_is_part_of_the_name() {
        let mut out = tar::Builder::new(Vec::new());
        for path in [r"a\b.txt", "a/b.txt"] {
            let mut header = tar::Header::new_old();
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_size(0);
            header.set_cksum();
            out.append(&header, io::empty()).unwrap();
        }
        let doc = tree(out.into_inner().unwrap(), "a.tar");
        assert_eq!(draw(&*doc), ["a/ 0", "a/b.txt 0", r"a\b.txt 0"]);
    }

    #[test]
    fn tars_of_all_kinds() {
        let plain = sample_tar();
        assert_eq!(draw(&*tree(plain.clone(), "a.tar")), TAR_TREE);
        let doc = tree(gz(&plain), "a.tar.gz");
        assert_eq!(draw(&*doc), TAR_TREE);
        let when = doc.children(None)[1].modified;
        assert_eq!(when.unix_seconds(), Some(1_700_000_000));
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&plain).unwrap();
        assert_eq!(draw(&*tree(bz.finish().unwrap(), "a.tbz2")), TAR_TREE);

        // Cut off, it shows what there was.
        let cut = tree(plain[..2048].to_vec(), "a.tar");
        assert_eq!(cut.children(None).len(), 1);
        let packed = gz(&plain);
        assert!(matches!(
            load(packed[..20].to_vec(), "a.tgz"),
            Err(Fail::Damaged)
        ));
    }

    /// Bytes that are somewhere else, and how many of them were fetched.
    struct Away(MemSource, Reach, AtomicU64);

    impl ByteSource for Away {
        fn len(&self) -> u64 {
            self.0.len()
        }
        fn local_path(&self) -> Option<&Path> {
            None
        }
        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            let count = self.0.read_at(offset, buf, cancel)?;
            self.2.fetch_add(count as u64, Relaxed);
            Ok(count)
        }
        fn reach(&self) -> Reach {
            self.1
        }
    }

    /// What a file shows from there, and how much of it was fetched for that.
    fn from(reach: Reach, bytes: &Arc<[u8]>, name: &str) -> (Result<Arc<dyn TreeDoc>, Fail>, u64) {
        let source = Arc::new(Away(
            MemSource::new(bytes.clone()),
            reach,
            AtomicU64::new(0),
        ));
        let kind = FileKind::of(name, &bytes[..4096]);
        let req = request_for(source.clone(), kind, name, (100, 100));
        let mut got = None;
        let result = Archives.load(Tier::Full, &req, &mut |content| got = Some(content));
        let result = result.map(|()| match got {
            Some(Content::Tree(tree)) => tree,
            other => panic!("{other:?}"),
        });
        (result, source.2.load(Relaxed))
    }

    /// Files of 100 KB that do not compress.
    fn noise_tar(files: usize) -> Vec<u8> {
        let mut out = tar::Builder::new(Vec::new());
        let mut state = 1u64;
        for i in 0..files {
            let content: Vec<u8> = std::iter::repeat_with(|| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()
            })
            .take(12_500)
            .flatten()
            .collect();
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            out.append_data(&mut header, format!("{i}.bin"), content.as_slice())
                .unwrap();
        }
        out.into_inner().unwrap()
    }

    #[test]
    fn little_is_fetched_from_far_away() {
        let bytes: Arc<[u8]> = gz(&noise_tar(300)).into();
        let len = bytes.len() as u64;
        assert!(len > 25 << 20);
        for far in [Reach::Share, Reach::Remote] {
            let (tree, read) = from(far, &bytes, "a.tar.gz");
            let all = tree.unwrap().summary();
            assert!(read <= 16 << 20, "{read}");
            assert!(all.cut && all.files > 0 && all.files < 200, "{all:?}");
        }
        // On this PC all of it is read, and so it is anywhere once a person has asked: then it says that it is here.
        let (tree, read) = from(Reach::Local, &bytes, "a.tar.gz");
        let all = tree.unwrap().summary();
        assert_eq!((all.files, all.cut, read), (300, false, len));
    }

    #[test]
    fn of_a_plain_tar_on_a_share_only_the_headers_are_read() {
        let bytes: Arc<[u8]> = noise_tar(300).into();
        let (here, much) = from(Reach::Local, &bytes, "a.tar");
        let (tree, read) = from(Reach::Share, &bytes, "a.tar");
        let tree = tree.unwrap();
        assert_eq!(draw(&*tree), draw(&*here.unwrap()));
        assert!(!tree.summary().cut);
        assert!(read < 400 << 10 && much > 300 * (16 << 10), "{read} {much}");
        // Small files are next to each other: one read still brings many of them.
        let mut small = tar::Builder::new(Vec::new());
        for i in 0..1000 {
            let mut header = tar::Header::new_gnu();
            header.set_size(500);
            small
                .append_data(&mut header, format!("{i}"), &[1; 500][..])
                .unwrap();
        }
        let bytes: Arc<[u8]> = small.into_inner().unwrap().into();
        let (tree, read) = from(Reach::Share, &bytes, "a.tar");
        assert_eq!(tree.unwrap().summary().files, 1000);
        assert!(read <= bytes.len() as u64 + 1024, "{read}");
    }

    /// Names over 100 characters and times with fractions each put an entry of their own before the file's.
    #[test]
    fn extra_headers_do_not_cut_the_list_of_a_plain_tar_on_a_share() {
        for pax in [false, true] {
            let mut out = tar::Builder::new(Vec::new());
            for i in 0..600 {
                let mut header = tar::Header::new_gnu();
                header.set_size(40_000);
                let name = if pax {
                    let time = [("mtime", &b"1766600000.123456"[..])];
                    out.append_pax_extensions(time).unwrap();
                    format!("{i}.bin")
                } else {
                    format!("{}/{i}.bin", "long".repeat(30))
                };
                out.append_data(&mut header, name, &[i as u8; 40_000][..])
                    .unwrap();
            }
            let bytes: Arc<[u8]> = out.into_inner().unwrap().into();
            let (here, _) = from(Reach::Local, &bytes, "a.tar");
            let (tree, read) = from(Reach::Share, &bytes, "a.tar");
            let tree = tree.unwrap();
            assert_eq!(draw(&*tree), draw(&*here.unwrap()));
            assert_eq!((tree.summary().files, tree.summary().cut), (600, false));
            // Less than 4 KB for each, so 4,000 of them stay within the limit.
            assert!(read < 600 * (4 << 10), "{pax} {read}");
        }
    }

    /// S3 in memory, which counts the bytes it sends and takes its time for each answer.
    fn from_s3(bytes: &Arc<[u8]>, answer: Duration) -> (Arc<dyn TreeDoc>, u64, u64) {
        struct Slow(Away, Duration, AtomicU64);
        impl ByteSource for Slow {
            fn len(&self) -> u64 {
                self.0.len()
            }
            fn local_path(&self) -> Option<&Path> {
                None
            }
            fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
                std::thread::sleep(self.1);
                self.2.fetch_add(1, Relaxed);
                self.0.read_at(offset, buf, cancel)
            }
            fn reach(&self) -> Reach {
                Reach::Remote
            }
        }
        let away = Away(
            MemSource::new(bytes.clone()),
            Reach::Remote,
            AtomicU64::new(0),
        );
        let source = Arc::new(Slow(away, answer, AtomicU64::new(0)));
        let req = request_for(source.clone(), FileKind::Tar, "a.tar", (100, 100));
        assert_eq!(Archives.cost(Tier::Full, &req), Some(Cost::Heavy));
        let mut got = None;
        Archives
            .load(Tier::Full, &req, &mut |content| got = Some(content))
            .unwrap();
        let Some(Content::Tree(tree)) = got else {
            panic!()
        };
        (tree, source.0.2.load(Relaxed), source.2.load(Relaxed))
    }

    #[test]
    fn of_a_plain_tar_in_s3_only_the_headers_are_read() {
        let bytes: Arc<[u8]> = noise_tar(300).into();
        let (here, _) = from(Reach::Local, &bytes, "a.tar");
        let (tree, read, requests) = from_s3(&bytes, Duration::ZERO);
        assert_eq!(draw(&*tree), draw(&*here.unwrap()));
        assert!(!tree.summary().cut);
        // The first request is for a part with some headers in it.
        assert!(read < 600 << 10 && requests <= 300, "{read} {requests}");

        // Small files, which lie next to each other: many with one request.
        let mut small = tar::Builder::new(Vec::new());
        for i in 0..1000 {
            let mut header = tar::Header::new_gnu();
            header.set_size(500);
            small
                .append_data(&mut header, format!("{i}"), &[1; 500][..])
                .unwrap();
        }
        let bytes: Arc<[u8]> = small.into_inner().unwrap().into();
        let (tree, read, requests) = from_s3(&bytes, Duration::ZERO);
        assert_eq!(tree.summary().files, 1000);
        assert!(
            read <= bytes.len() as u64 && requests < 10,
            "{read} {requests}"
        );
    }

    #[test]
    fn a_slow_server_is_asked_for_more_at_once_and_never_for_too_much() {
        let mut out = tar::Builder::new(Vec::new());
        for i in 0..1200 {
            let mut header = tar::Header::new_gnu();
            header.set_size(20_000);
            out.append_data(&mut header, format!("{i}"), &[1; 20_000][..])
                .unwrap();
        }
        let bytes: Arc<[u8]> = out.into_inner().unwrap().into();
        assert!(bytes.len() > 20 << 20);
        let (tree, read, requests) = from_s3(&bytes, Duration::from_millis(20));
        let all = tree.summary();
        assert!(all.cut && all.files > 700, "{all:?}");
        assert!(read <= 16 << 20, "{read}");
        assert!(requests < 80, "{requests}");
    }

    #[test]
    fn extra_headers_do_not_cut_the_list_of_a_plain_tar_in_s3() {
        let mut out = tar::Builder::new(Vec::new());
        for i in 0..600 {
            let mut header = tar::Header::new_gnu();
            header.set_size(40_000);
            let time = [("mtime", &b"1766600000.123456"[..])];
            out.append_pax_extensions(time).unwrap();
            out.append_data(&mut header, format!("{i}.bin"), &[i as u8; 40_000][..])
                .unwrap();
        }
        let bytes: Arc<[u8]> = out.into_inner().unwrap().into();
        let (tree, read, _) = from_s3(&bytes, Duration::ZERO);
        assert_eq!((tree.summary().files, tree.summary().cut), (600, false));
        assert!(read < 600 * (4 << 10), "{read}");
    }

    #[test]
    fn a_small_one_on_a_share_is_listed_in_full() {
        let bytes: Arc<[u8]> = gz(&noise_tar(20)).into();
        let (tree, read) = from(Reach::Share, &bytes, "a.tar.gz");
        let all = tree.unwrap().summary();
        assert_eq!((all.files, all.cut), (20, false));
        assert_eq!(read, bytes.len() as u64);
    }

    #[test]
    fn a_person_is_asked_when_the_limit_brings_nothing() {
        let mut bytes = b"\x28\xB5\x2F\xFD\x04\x88".to_vec();
        // A window of 128 MB, and raw blocks of 128 KB: nothing comes out before the window is full.
        for _ in 0..200 {
            bytes.extend(&(((128 << 10) << 3) as u32).to_le_bytes()[..3]);
            bytes.extend(vec![7; 128 << 10]);
        }
        let bytes: Arc<[u8]> = bytes.into();
        let (result, read) = from(Reach::Share, &bytes, "a.tar.zst");
        assert!(matches!(result, Err(Fail::TooLarge(len)) if len == bytes.len() as u64));
        assert!(read <= 16 << 20, "{read}");
    }

    #[test]
    fn limits_by_place() {
        let (long, large) = (Duration::from_secs(5), 17 << 20);
        let here = Limits::of(Reach::Local, large);
        assert_eq!((here.read, here.time), (u64::MAX, long));
        let share = Limits::of(Reach::Share, large);
        assert_eq!((share.read, share.time), (16 << 20, Duration::from_secs(1)));
        // One that is no larger than what may be read has the time to be unpacked.
        for small in [0, 5 << 20, 16 << 20] {
            let share = Limits::of(Reach::Share, small);
            assert_eq!((share.read, share.time), (16 << 20, long));
        }
        let cost = |reach, len| {
            let source = Away(MemSource::new(vec![0; len]), reach, AtomicU64::new(0));
            let kind = FileKind::CompressedTar;
            let req = request_for(Arc::new(source), kind, "a.tgz", (100, 100));
            Archives.cost(Tier::Full, &req)
        };
        assert_eq!(cost(Reach::Local, 5 << 20), Some(Cost::Slow));
        assert_eq!(cost(Reach::Share, 1 << 20), Some(Cost::Slow));
        assert_eq!(cost(Reach::Share, 5 << 20), Some(Cost::Heavy));
        assert_eq!(cost(Reach::Remote, 1 << 20), Some(Cost::Heavy));
    }

    #[test]
    fn a_single_compressed_file() {
        let got = load(gz(b"2026-12-24 INFO started\n"), "server.log.gz").unwrap();
        let Some(Content::Text(doc)) = got.last() else {
            panic!("{got:?}")
        };
        let line = doc.lines(0..1)[0].clone().unwrap();
        assert_eq!(&*line.text, "2026-12-24 INFO started");
        assert_eq!(doc.cut(), None);
        // The size is said when all of it was unpacked, and not made up when it wasn't.
        for (size, known) in [
            (5000, true),
            (MOST_TEXT + 1024, true),
            (MOST_TEXT + 1025, false),
        ] {
            let doc = tree(gz(&vec![0; size as usize]), "disk.img.gz");
            let node = &doc.children(None)[0];
            assert_eq!(&*node.name, "disk.img");
            assert_eq!(node.size_unknown, !known, "{size}");
            assert_eq!(node.size, if known { size } else { 0 });
        }
    }

    #[test]
    fn a_long_compressed_text_says_that_it_is_the_first_part() {
        let text = "2026-12-24 08:15:00 INFO a line of an old log\n".repeat(120_000);
        let got = load(gz(text.as_bytes()), "server.log.gz").unwrap();
        let Some(Content::Text(doc)) = got.last() else {
            panic!("{got:?}")
        };
        assert_eq!(doc.cut(), Some(Cut::AfterLine));
        let (lines, complete) = doc.line_count();
        assert!(complete && lines > 80_000 && lines < 120_000, "{lines}");
        // No half line at the end.
        doc.fetch(lines - 1..lines, &Cancel::new()).unwrap();
        let last = doc.lines(lines - 1..lines)[0].clone().unwrap();
        assert!(last.text.ends_with("an old log"), "{}", last.text);
    }

    /// The text in a compressed file: its lines, and how it ends.
    fn text(bytes: Vec<u8>, name: &str) -> (Vec<String>, Option<Cut>) {
        let Some(Content::Text(doc)) = load(bytes, name).unwrap().pop() else {
            panic!("no text")
        };
        let (count, complete) = doc.line_count();
        assert!(complete);
        doc.fetch(0..count, &Cancel::new()).unwrap();
        let lines = doc.lines(0..count).into_iter();
        let lines = lines.map(|line| line.unwrap().text.to_string());
        (lines.collect(), doc.cut())
    }

    #[test]
    fn a_long_line_at_the_cut_stays() {
        let head_then_long = [&b"first line\n"[..], &b"abcdefgh ".repeat(700_000)].concat();
        let (lines, cut) = text(gz(&head_then_long), "a.log.gz");
        assert_eq!((lines.len(), cut), (2, Some(Cut::InLine)));
        assert!(lines[0] == "first line" && lines[1].starts_with("abcdefgh abc"));

        let one_line = [&b"{\"rows\":["[..], &b"1234567,".repeat(800_000), b"0]}"].concat();
        let (lines, cut) = text(gz(&one_line), "a.json.gz");
        assert_eq!((lines.len(), cut), (1, Some(Cut::InLine)));
        assert!(lines[0].starts_with("{\"rows\":[1234567,"));
    }

    #[test]
    fn what_was_unpacked_before_an_error_stays() {
        let log: String = (0..3000)
            .map(|i: u64| format!("line {i} {:x}\n", i.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
            .collect();
        let whole = gz(format!("{log}THE LAST LINE").as_bytes());
        // Zeros after the end are no error, and neither is a second part.
        let padded = [&whole[..], &[0; 512]].concat();
        let (lines, cut) = text(padded, "a.log.gz");
        assert_eq!((lines.len(), cut), (3001, None));
        assert_eq!(lines[3000], "THE LAST LINE");
        let two = [&whole[..], &gz(b"\nmore")].concat();
        let (lines, cut) = text(two, "a.log.gz");
        assert_eq!((lines.len(), cut), (3002, None));

        let (lines, cut) = text(whole[..whole.len() * 2 / 3].to_vec(), "a.log.gz");
        assert_eq!(cut, Some(Cut::Unreadable));
        assert!((1500..2500).contains(&lines.len()), "{}", lines.len());
        // Only the checksum is wrong, and all of the text is there.
        let mut wrong_sum = whole;
        let at = wrong_sum.len() - 6;
        wrong_sum[at] ^= 0xFF;
        let (lines, cut) = text(wrong_sum, "a.log.gz");
        assert_eq!((lines.len(), cut), (3001, Some(Cut::Unreadable)));
    }

    #[test]
    fn a_text_of_the_limit_is_whole_and_one_byte_more_is_cut() {
        let most = MOST_TEXT as usize + 1024;
        let line = [&[b'x'; 127][..], b"\n"].concat();
        let mut exact = line.repeat(most / 128);
        assert_eq!(exact.len(), most);
        let (lines, cut) = text(gz(&exact), "a.txt.gz");
        assert_eq!((lines.len(), cut), (most / 128, None));
        exact.push(b'y');
        let (lines, cut) = text(gz(&exact), "a.txt.gz");
        assert_eq!((lines.len(), cut), (most / 128, Some(Cut::AfterLine)));
    }

    #[test]
    fn no_letter_is_cut_in_two() {
        use std::iter::repeat_n;
        let most = MOST_TEXT as usize + 1024;
        for letter in ["ש", "€", "😀"] {
            for shift in 0..letter.len() {
                // Short lines after a long one, so that the end can be read, and the cut is in the last of them.
                let mut long = "a".repeat(shift);
                long.extend(repeat_n(letter, most / letter.len() + 9));
                let doc = MemSource::first_part(long.as_bytes()[..most].to_vec());
                assert_eq!(doc.cut(), Some(Cut::InLine));
                let mut bytes = vec![0; doc.len() as usize];
                doc.read_at(0, &mut bytes, &Cancel::new()).unwrap();
                assert!(most - bytes.len() < letter.len());
                assert!(std::str::from_utf8(&bytes).is_ok(), "{letter} {shift}");
            }
        }
        // The same in UTF-16, which is cut after a line if it has any.
        let wide = |text: &str| -> Vec<u8> {
            let units = std::iter::once(0xFEFF).chain(text.encode_utf16());
            units.flat_map(u16::to_le_bytes).collect()
        };
        let end = |doc: MemSource| {
            let mut bytes = vec![0; doc.len() as usize];
            doc.read_at(0, &mut bytes, &Cancel::new()).unwrap();
            let units = bytes.as_chunks::<2>().0.iter();
            let units: Vec<u16> = units.map(|u| u16::from_le_bytes(*u)).collect();
            (String::from_utf16(&units).unwrap(), doc.cut())
        };
        let faces = wide(&"😀".repeat(5000));
        for less in 1..4 {
            let (text, cut) = end(MemSource::first_part(faces[..faces.len() - less].to_vec()));
            assert_eq!((text.chars().count(), cut), (5000, Some(Cut::InLine)));
        }
        let (text, cut) = end(MemSource::first_part(
            wide(&"שורה\r\n".repeat(5000))[..59_995].to_vec(),
        ));
        assert!(text.ends_with("שורה\r\n"));
        assert_eq!(cut, Some(Cut::AfterLine));
        // One byte for each letter: the last one is whole, whatever it looks like in UTF-8.
        let old = [b"\xF9\xEC\xE5\xED ".repeat(2000), b"\xF9".to_vec()].concat();
        assert_eq!(MemSource::first_part(old.clone()).len(), old.len() as u64);
    }

    #[test]
    fn nonsense_is_an_error() {
        for magic in [
            &b"PK\x03\x04"[..],
            b"7z\xBC\xAF\x27\x1C",
            b"\x1F\x8B",
            b"BZh9",
            b"\xFD7zXZ\0",
            b"\x28\xB5\x2F\xFD",
        ] {
            let mut bytes = magic.to_vec();
            bytes.extend((0..5000u32).map(|i| ((i * 31) >> 3) as u8));
            assert!(load(bytes, "x").is_err(), "{magic:?}");
        }
    }
}
