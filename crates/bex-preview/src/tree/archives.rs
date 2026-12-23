//! Lists of what is in an archive, without unpacking it.

use std::{
    io::{self, BufRead, BufReader, Read},
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::Time;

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
const LONGEST: Duration = Duration::from_secs(5);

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
            FileKind::CompressedTar if far => Cost::Heavy,
            _ => Cost::Slow,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        match req.kind {
            FileKind::Zip => zip(req, emit),
            FileKind::SevenZ => seven_z(req, emit),
            FileKind::Tar => {
                let reader = WindowReader::new(req.source.clone(), req.cancel.clone());
                let mut archive = tar::Archive::new(reader);
                let entries = archive.entries_with_seek()?;
                tar(entries, req, emit, &|| false)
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
        };
        tree.add_path(&name, about);
    }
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
    let mut tree = Builder::default();
    let mut told = Instant::now();
    let mut pause = Duration::from_millis(50);
    for entry in entries {
        req.cancel.check()?;
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) if stop() => {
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
            Err(e) => return Err(io_fail(e, &req.cancel)),
        };
        let kind = entry.header().entry_type();
        let about = About {
            folder: kind.is_dir(),
            size: entry.size(),
            packed: None,
            modified: entry.header().mtime().map_or(Time::UNKNOWN, |s| {
                Time::from_unix(i64::try_from(s).unwrap_or(0), 0)
            }),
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

/// Unpacks as it is read, and says when it has done enough.
struct Limited<R> {
    inner: R,
    read: Arc<std::sync::atomic::AtomicU64>,
    start: Instant,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.read.load(Relaxed) > MOST_UNPACKED || self.start.elapsed() > LONGEST {
            self.read.store(u64::MAX, Relaxed);
            return Err(io::Error::other("enough"));
        }
        let count = self.inner.read(buf)?;
        self.read.fetch_add(count as u64, Relaxed);
        Ok(count)
    }
}

fn unpacker(source: &Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Box<dyn Read>, Fail> {
    let mut reader = WindowReader::new(source.clone(), cancel.clone());
    let start = reader.fill_buf()?;
    Ok(if start.starts_with(b"\x1F\x8B") {
        Box::new(flate2::bufread::MultiGzDecoder::new(reader))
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
    let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut reader = BufReader::with_capacity(
        64 << 10,
        Limited {
            inner: unpacker(&req.source, &req.cancel)?,
            read: count.clone(),
            start: Instant::now(),
        },
    );
    let mut head = Vec::new();
    // `by_ref` and `take`, because one read may return any part of it.
    (&mut reader)
        .take(1024)
        .read_to_end(&mut head)
        .map_err(|e| io_fail(e, &req.cancel))?;
    if is_tar(&head) {
        let mut archive = tar::Archive::new(io::Cursor::new(head).chain(reader));
        let entries = archive.entries()?;
        let stop = || count.load(std::sync::atomic::Ordering::Relaxed) == u64::MAX;
        return tar(entries, req, emit, &stop);
    }
    // One compressed file. Its name is the archive's without the last part.
    let name: Arc<str> = req
        .name
        .rsplit_once('.')
        .map_or(&*req.name, |(name, _)| name)
        .into();
    let mut bytes = head;
    let rest = reader.take(MOST_TEXT).read_to_end(&mut bytes);
    if let Err(e) = rest
        && bytes.len() < 2048
    {
        return Err(io_fail(e, &req.cancel));
    }
    req.cancel.check()?;
    let kind = match FileKind::of(&name, &bytes[..bytes.len().min(4096)]) {
        kind if Texts.handles(kind) => kind,
        _ => FileKind::Unknown,
    };
    let inside = Request {
        source: Arc::new(MemSource::new(bytes)),
        kind,
        name: name.clone(),
        ..req.clone()
    };
    match Texts.load(Tier::Full, &inside, emit) {
        Err(Fail::Unsupported) => {
            let mut tree = Builder::default();
            let about = About {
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
    use crate::{model::TreeDoc, testing::request, tree::draw};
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

    #[test]
    fn a_single_compressed_file() {
        let got = load(gz(b"2026-12-24 INFO started\n"), "server.log.gz").unwrap();
        let Some(Content::Text(doc)) = got.last() else {
            panic!("{got:?}")
        };
        let line = doc.lines(0..1)[0].clone().unwrap();
        assert_eq!(&*line.text, "2026-12-24 INFO started");
        let doc = tree(gz(&[0; 5000]), "disk.img.gz");
        assert_eq!(&*doc.children(None)[0].name, "disk.img");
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
