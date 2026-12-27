//! Zip archives: their list of files, and the unpacking of single entries.
//!
//! The list is read by our own code. The `zip` crate keeps one entry per name, so of two files with the same name one
//! would silently be missing, and it builds a good deal more per entry than a listing needs. The crate still does the
//! difficult part, encryption and the methods nobody uses any more: see [`with_reader`].

use std::{
    borrow::Cow,
    io::{self, BufReader, Read},
    ops::Range,
    sync::Arc,
};

use bex_core::{
    entry::{Attrs, Time},
    error::{Error, Result},
    job::Cancel,
};
use bex_platform::Secret;
use zip::{
    ZipArchive,
    read::{ArchiveOffset, Config},
    result::ZipError,
};

use crate::{
    contents::Contents,
    error::{damaged, from_decoder, unknown_method, wrong_password},
    format::ZstdFrames,
    names::{Encoding, Separators},
    source::{Section, Source, read_exact_at},
    tree::{Item, Stamp, Tree, What},
};

pub(crate) const STORED: u16 = 0;
pub(crate) const DEFLATED: u16 = 8;
const ZSTD: u16 = 93;
const AES: u16 = 99;

/// Bit 0 of the flags: the data is encrypted.
pub(crate) const ENCRYPTED: u16 = 1;
/// Bit 11: name and comment are UTF-8.
const UTF_8: u16 = 1 << 11;

const LOCAL: &[u8; 4] = b"PK\x03\x04";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const END: &[u8; 4] = b"PK\x05\x06";
const END_64: &[u8; 4] = b"PK\x06\x06";
const LOCATOR_64: &[u8; 4] = b"PK\x06\x07";

const LOCAL_LEN: usize = 30;
const CENTRAL_LEN: usize = 46;
const END_LEN: usize = 22;
const LOCATOR_LEN: usize = 20;
const END_64_LEN: usize = 56;

/// A directory larger than this has more entries than [`Tree`] takes.
const LARGEST_DIRECTORY: u64 = 2 << 30;

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from(u16_at(bytes, at)) | u32::from(u16_at(bytes, at + 2)) << 16
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from(u32_at(bytes, at)) | u64::from(u32_at(bytes, at + 4)) << 32
}

/// Where the list of files is.
struct Directory {
    at: Range<u64>,
    /// Added to every offset in the archive. Not 0 if something was put in front of it, like the program of an
    /// archive that extracts itself.
    base: u64,
    entries: u64,
}

/// The end of a file, where a zip says where its directory is.
fn tail(source: &dyn Source) -> Result<(u64, Vec<u8>)> {
    let most = (END_LEN + usize::from(u16::MAX)) as u64;
    let start = source.len().saturating_sub(most);
    let mut tail = vec![0; (source.len() - start) as usize];
    read_exact_at(source, start, &mut tail)?;
    Ok((start, tail))
}

/// Positions of end records, the last one first. A comment can contain something that looks like one.
fn ends(tail: &[u8]) -> impl Iterator<Item = usize> {
    (0..(tail.len() + 1).saturating_sub(END_LEN))
        .rev()
        .filter(|&at| tail[at..].starts_with(END))
        .filter(|&at| at + END_LEN + usize::from(u16_at(tail, at + 20)) <= tail.len())
}

/// Whether there is a zip in a file that doesn't start like one.
pub(crate) fn has_directory(source: &dyn Source) -> Result<bool> {
    Ok(find_directory(source).is_ok_and(|directory| directory.entries > 0))
}

fn find_directory(source: &dyn Source) -> Result<Directory> {
    let (start, tail) = tail(source)?;
    for at in ends(&tail) {
        let record = &tail[at..at + END_LEN];
        let mut end = start + at as u64;
        let mut entries = u64::from(u16_at(record, 10));
        let mut size = u64::from(u32_at(record, 12));
        let mut offset = u64::from(u32_at(record, 16));
        if let Some((position, record)) = end_64(source, end)? {
            end = position;
            entries = u64_at(&record, 32);
            size = u64_at(&record, 40);
            offset = u64_at(&record, 48);
        }
        // The directory ends where the end record starts, whatever has been put in front of the archive since.
        let Some(begin) = end.checked_sub(size) else {
            continue;
        };
        let Some(base) = begin.checked_sub(offset) else {
            continue;
        };
        for (begin, base) in [(begin, base), (offset, 0)] {
            let mut signature = [0; 4];
            let there = entries == 0
                || (read_exact_at(source, begin, &mut signature).is_ok() && signature == *CENTRAL);
            if there {
                return Ok(Directory {
                    at: begin..begin + size,
                    base,
                    entries,
                });
            }
        }
    }
    Err(damaged(
        "the list of files is missing; the file may be incomplete",
    ))
}

/// The end record of an archive with large files or many of them, and where it is.
fn end_64(source: &dyn Source, end: u64) -> Result<Option<(u64, [u8; END_64_LEN])>> {
    let Some(at) = end.checked_sub(LOCATOR_LEN as u64) else {
        return Ok(None);
    };
    let mut locator = [0; LOCATOR_LEN];
    read_exact_at(source, at, &mut locator)?;
    if !locator.starts_with(LOCATOR_64) {
        return Ok(None);
    }
    // Where it says, or directly before if something was put in front of the archive.
    let before = at.checked_sub(END_64_LEN as u64);
    for at in [Some(u64_at(&locator, 8)), before].into_iter().flatten() {
        let mut record = [0; END_64_LEN];
        if read_exact_at(source, at, &mut record).is_ok() && record.starts_with(END_64) {
            return Ok(Some((at, record)));
        }
    }
    Ok(None)
}

/// One record of the directory.
struct Record<'a> {
    fixed: &'a [u8],
    name: &'a [u8],
    extra: &'a [u8],
    /// The whole record's length.
    len: usize,
}

impl<'a> Record<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let fixed = bytes.get(..CENTRAL_LEN)?;
        if !fixed.starts_with(CENTRAL) {
            return None;
        }
        let name_end = CENTRAL_LEN + usize::from(u16_at(fixed, 28));
        let extra_end = name_end + usize::from(u16_at(fixed, 30));
        Some(Self {
            fixed,
            name: bytes.get(CENTRAL_LEN..name_end)?,
            extra: bytes.get(name_end..extra_end)?,
            len: extra_end + usize::from(u16_at(fixed, 32)),
        })
    }

    fn flags(&self) -> u16 {
        u16_at(self.fixed, 8)
    }

    /// The extra fields, by number. Damaged ones end the list.
    fn extras(&self) -> impl Iterator<Item = (u16, &'a [u8])> + use<'a> {
        let mut rest = self.extra;
        std::iter::from_fn(move || {
            let (header, after) = rest.split_at_checked(4)?;
            let (field, after) = after.split_at_checked(u16_at(header, 2).into())?;
            rest = after;
            Some((u16_at(header, 0), field))
        })
    }

    /// The name, if the record says how it is written. The other names need a guess.
    fn decided_name(&self) -> Option<Cow<'a, str>> {
        // Unicode Path: UTF-8, valid only while the plain name is the one it was made for. Also beside a name in ASCII, and
        // whatever version it claims: the list in the preview does it that way (the `zip` crate), and an item that is opened
        // or dragged there is found here by its name.
        let unicode = self.extras().find_map(|(id, field)| {
            let (head, name) = field.split_at_checked(5)?;
            (id == 0x7075 && u32_at(head, 1) == crc32fast::hash(self.name)).then_some(name)
        });
        if let Some(name) = unicode.and_then(|name| std::str::from_utf8(name).ok()) {
            return Some(name.into());
        }
        if self.name.is_ascii() {
            return Some(String::from_utf8_lossy(self.name));
        }
        (self.flags() & UTF_8 != 0).then(|| String::from_utf8_lossy(self.name))
    }

    fn time(&self) -> Stamp {
        let mut unix = None;
        for (id, field) in self.extras() {
            match (id, field) {
                // NTFS: a reserved number, then attribute 1 with three times.
                (0x000A, [_, _, _, _, 1, 0, 24, 0, times @ ..]) if times.len() >= 24 => {
                    return Stamp::Exact(Time::from_filetime(u64_at(times, 0) as i64));
                }
                // Extended timestamp: the first bit says that the modification time is there.
                (0x5455, [flags, time @ ..]) if flags & 1 != 0 && time.len() >= 4 => {
                    unix = Some(Time::from_unix(i64::from(u32_at(time, 0) as i32), 0));
                }
                _ => {}
            }
        }
        unix.map_or(
            Stamp::Dos {
                time: u16_at(self.fixed, 12),
                date: u16_at(self.fixed, 14),
            },
            Stamp::Exact,
        )
    }

    fn item(&self, at: u64, base: u64) -> Item {
        let mut sizes = [
            u64::from(u32_at(self.fixed, 24)), // unpacked
            u64::from(u32_at(self.fixed, 20)), // packed
            u64::from(u32_at(self.fixed, 42)), // offset
        ];
        if sizes.contains(&u32::MAX.into())
            && let Some((_, mut field)) = self.extras().find(|(id, _)| *id == 1)
        {
            // Zip64: only the values that didn't fit, in this order.
            for size in sizes
                .iter_mut()
                .filter(|size| **size == u64::from(u32::MAX))
            {
                let Some((value, rest)) = field.split_at_checked(8) else {
                    break;
                };
                *size = u64_at(value, 0);
                field = rest;
            }
        }
        let [size, packed, offset] = sizes;
        Item {
            size,
            packed,
            at: base.saturating_add(offset),
            record: at,
            crc: u32_at(self.fixed, 16),
            method: u16_at(self.fixed, 10),
            flags: self.flags(),
            stamp: self.time(),
            ..Item::default()
        }
    }

    /// Attributes, what it is, and whether it says that it is a folder.
    fn kind(&self) -> (Attrs, What, bool) {
        let attributes = u32_at(self.fixed, 38);
        match self.fixed[5] {
            // Unix and macOS: the file mode is in the upper half. 0 if the program didn't care.
            3 | 19 => {
                let (what, folder) = unix_kind(attributes >> 16);
                (Attrs::empty(), what, folder)
            }
            // The systems that have DOS attributes.
            0 | 10 | 11 | 14 => (dos_attrs(attributes), What::File, attributes & 0x10 != 0),
            _ => (Attrs::empty(), What::File, false),
        }
    }
}

/// What a Unix file mode says, and whether it is a folder. Modes without a type are files.
pub(crate) fn unix_kind(mode: u32) -> (What, bool) {
    match mode & 0o170_000 {
        0 | 0o100_000 => (What::File, false),
        0o040_000 => (What::File, true),
        _ => (What::Link, false),
    }
}

/// The attributes that are worth keeping, from the way Windows writes them. "Archive" is set on every new file anyway.
pub(crate) fn dos_attrs(attributes: u32) -> Attrs {
    Attrs::from_windows(attributes, 0) & (Attrs::READ_ONLY | Attrs::HIDDEN | Attrs::SYSTEM)
}

/// Reads the list of files.
///
/// `chosen` is for names that don't say how they are written. `None` guesses.
pub(crate) fn read(
    source: &dyn Source,
    chosen: Option<Encoding>,
    cancel: &Cancel,
) -> Result<Contents> {
    let directory = find_directory(source)?;
    let size = directory.at.end - directory.at.start;
    if size > LARGEST_DIRECTORY {
        return Err(damaged("the list of files is too large"));
    }
    let mut bytes = vec![0; size as usize];
    for (i, part) in bytes.chunks_mut(4 << 20).enumerate() {
        cancel.check()?;
        read_exact_at(source, directory.at.start + ((i as u64) << 22), part)?;
    }
    let bytes = &bytes[..];

    let records = || {
        let mut at = 0;
        std::iter::from_fn(move || {
            let record = Record::new(bytes.get(at..)?)?;
            let start = at;
            at += record.len;
            Some((start, record))
        })
    };
    let undecided = || {
        records()
            .filter(|(_, record)| record.decided_name().is_none())
            .map(|(_, record)| record.name)
    };
    let undecided_names = undecided().next().is_some();
    let encoding = chosen.unwrap_or_else(|| {
        let mut legacy = undecided()
            .filter(|name| std::str::from_utf8(name).is_err())
            .peekable();
        if legacy.peek().is_some() {
            Encoding::guess(legacy)
        } else {
            Encoding::UTF_8
        }
    });
    // Without a choice by the user, what can be UTF-8 is: other encodings hardly ever look like it by accident.
    let decode = |name| match std::str::from_utf8(name) {
        Ok(name) if chosen.is_none() => Cow::Borrowed(name),
        _ => encoding.decode(name),
    };

    let mut contents = Contents::new(Tree::new(Separators::Both));
    contents.encoding = undecided_names.then_some(encoding);
    // Not what the archive claims, which can be anything.
    let most = bytes.len() / (CENTRAL_LEN + 1);
    let expected = usize::try_from(directory.entries).map_or(most, |n| n.min(most));
    contents
        .tree
        .reserve(expected, bytes.len() - expected * CENTRAL_LEN);
    let mut found = 0u64;
    for (at, record) in records() {
        if found.is_multiple_of(4096) {
            cancel.check()?;
        }
        found += 1;
        let name = record.decided_name().unwrap_or_else(|| decode(record.name));
        let (attrs, what, folder) = record.kind();
        let item = Item {
            attrs,
            what,
            ..record.item(directory.at.start + at as u64, directory.base)
        };
        contents.encrypted |= item.flags & ENCRYPTED != 0;
        contents.add(&name, folder && item.size == 0, item);
    }
    // Old programs write only the lower 16 bits when there are more.
    if found as u16 != directory.entries as u16 {
        contents.incomplete = true;
        contents.problems.damaged(
            "",
            "the list of files is damaged and some are missing from it",
        );
    }
    contents.tree.finish();
    Ok(contents)
}

/// The length of the header in front of an entry's data. `None` if there is none here.
pub(crate) fn local_header_len(bytes: &[u8]) -> Option<usize> {
    let header = bytes.get(..LOCAL_LEN)?;
    header
        .starts_with(LOCAL)
        .then(|| LOCAL_LEN + usize::from(u16_at(header, 26)) + usize::from(u16_at(header, 28)))
}

pub(crate) fn no_header() -> Error {
    damaged("its data is not where the list of files says")
}

/// Where an entry's data starts.
fn data_at(source: &dyn Source, item: &Item) -> Result<u64> {
    let mut header = [0; LOCAL_LEN];
    read_exact_at(source, item.at, &mut header)?;
    let len = local_header_len(&header).ok_or_else(no_header)?;
    Ok(item.at + len as u64)
}

/// Whether an entry is packed in one of the two usual ways and not encrypted.
pub(crate) fn is_plain(item: &Item) -> bool {
    item.flags & ENCRYPTED == 0 && matches!(item.method, STORED | DEFLATED)
}

/// What is wrong with an entry that claims what can't be, in an archive of some length.
pub(crate) fn damage(item: &Item, archive: u64) -> Option<Error> {
    let end = item.at.checked_add(item.packed);
    if end.is_none_or(|end| end > archive) {
        return Some(damaged("the file ends too early"));
    }
    let possible = match item.method {
        STORED if item.flags & ENCRYPTED == 0 => item.size == item.packed,
        STORED => item.size <= item.packed,
        // The shortest thing it can say is two bits long and stands for 258 bytes.
        DEFLATED => item.size <= item.packed.saturating_mul(1032),
        // Bzip2 makes 47 MB of the same byte into 40 bytes, and nothing does better.
        _ => item.size <= item.packed.saturating_mul(2_000_000),
    };
    (!possible).then(|| damaged("its size can't be true"))
}

/// The packed data of an entry.
pub(crate) fn packed(source: &Arc<dyn Source>, item: &Item) -> Result<Section> {
    let at = data_at(&**source, item)?;
    let section = Section::new(source.clone(), at, item.packed);
    if section.len() < item.packed {
        return Err(damaged("the file ends too early"));
    }
    Ok(section)
}

/// Counts and checks what comes out of a decoder. An error at the end if it is not what the archive promised.
struct Checked<R> {
    inner: R,
    hasher: crc32fast::Hasher,
    left: u64,
    crc: u32,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n as u64 > self.left {
            return Err(io::Error::other(damaged("it is larger than declared")));
        }
        self.left -= n as u64;
        self.hasher.update(&buf[..n]);
        if n == 0 {
            if self.left > 0 {
                return Err(io::Error::other(damaged("it ends too early")));
            }
            if self.hasher.clone().finalize() != self.crc {
                return Err(io::Error::other(damaged("its checksum is wrong")));
            }
        }
        Ok(n)
    }
}

/// Reads an entry that isn't encrypted, from a thread of the caller's choice. `None` for one that needs
/// [`with_reader`].
pub(crate) fn reader(
    source: &Arc<dyn Source>,
    item: &Item,
) -> Result<Option<Box<dyn Read + Send>>> {
    if item.flags & ENCRYPTED != 0 || !matches!(item.method, STORED | DEFLATED | ZSTD) {
        return Ok(None);
    }
    let packed = BufReader::with_capacity(256 * 1024, packed(source, item)?);
    let inner: Box<dyn Read + Send> = match item.method {
        STORED => Box::new(packed),
        DEFLATED => Box::new(flate2::bufread::DeflateDecoder::new(packed)),
        _ => Box::new(ZstdFrames::new(packed)),
    };
    Ok(Some(Box::new(Checked {
        inner,
        hasher: crc32fast::Hasher::new(),
        left: item.size,
        crc: item.crc,
    })))
}

/// Calls `f` with the unpacked contents of any entry. Kind `Auth` if the password is missing or wrong.
///
/// The `zip` crate can't be handed a single entry, so it gets an archive with nothing else in it: the entry's own
/// bytes, followed by a directory that lists just that.
pub(crate) fn with_reader(
    source: &Arc<dyn Source>,
    item: &Item,
    password: Option<&Secret>,
    f: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    if let Some(mut reader) = reader(source, item)? {
        return f(&mut *reader);
    }
    let encrypted = item.flags & ENCRYPTED != 0;
    let password = match (encrypted, password) {
        (false, _) => None,
        (true, None) => return Err(wrong_password()),
        (true, Some(password)) => Some(password.reveal().as_bytes()),
    };
    let alone = Alone::new(source, item)?;
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    let reader = BufReader::with_capacity(256 * 1024, Section::all(Arc::new(alone)));
    let mut archive = ZipArchive::with_config(config, reader).map_err(zip_error)?;
    let mut reader = match password {
        Some(password) => archive.by_index_decrypt(0, password),
        None => archive.by_index(0),
    }
    .map_err(zip_error)?;
    // One wrong password in 256 gets past the check of the old encryption, and then the data makes no sense.
    let old = encrypted && item.method != AES;
    let mut unreadable = false;
    let done = f(&mut Noting {
        inner: &mut reader,
        failed: &mut unreadable,
    });
    match done {
        Err(e) if old && unreadable && crate::is_damaged(&e) => {
            Err(wrong_password().with_text("the password is wrong, or the file is damaged"))
        }
        done => done,
    }
}

/// Remembers that reading failed, so that a failed write isn't taken for it.
struct Noting<'a, R> {
    inner: R,
    failed: &'a mut bool,
}

impl<R: Read> Read for Noting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).inspect_err(|_| *self.failed = true)
    }
}

fn zip_error(e: ZipError) -> Error {
    match e {
        ZipError::Io(e) => from_decoder(e),
        ZipError::InvalidPassword => wrong_password(),
        ZipError::CompressionMethodNotSupported(method) => {
            unknown_method(format!("compression method {method}"))
        }
        ZipError::UnsupportedArchive(why) => unknown_method(why),
        e => damaged(e.to_string()),
    }
}

/// An archive with one entry of another.
struct Alone {
    source: Arc<dyn Source>,
    start: u64,
    entry: u64,
    directory: Vec<u8>,
}

impl Alone {
    fn new(source: &Arc<dyn Source>, item: &Item) -> Result<Self> {
        let entry = (data_at(&**source, item)? - item.at).checked_add(item.packed);
        let entry = entry
            .filter(|entry| *entry <= source.len() - item.at)
            .ok_or_else(|| damaged("the file ends too early"))?;
        let mut fixed = [0; CENTRAL_LEN];
        read_exact_at(&**source, item.record, &mut fixed)?;
        let variable = usize::from(u16_at(&fixed, 28)) + usize::from(u16_at(&fixed, 30));
        let mut bytes = vec![0; CENTRAL_LEN + variable];
        read_exact_at(&**source, item.record, &mut bytes)?;
        let record = Record::new(&bytes).ok_or_else(no_header)?;

        // The other extra fields say how it is encrypted.
        let mut extra = Vec::new();
        let sizes = [item.size, item.packed];
        let large = sizes.iter().any(|size| *size >= u32::MAX.into());
        if large {
            extra.extend([1, 0, 16, 0]);
            extra.extend(sizes.iter().flat_map(|size| size.to_le_bytes()));
        }
        for (id, field) in record.extras().filter(|(id, _)| *id != 1) {
            extra.extend(id.to_le_bytes());
            extra.extend((field.len() as u16).to_le_bytes());
            extra.extend(field);
        }
        let extra_len =
            u16::try_from(extra.len()).map_err(|_| damaged("its extra fields are too long"))?;
        let short = |size: u64| if large { u32::MAX } else { size as u32 };
        fixed[20..24].copy_from_slice(&short(item.packed).to_le_bytes());
        fixed[24..28].copy_from_slice(&short(item.size).to_le_bytes());
        fixed[30..32].copy_from_slice(&extra_len.to_le_bytes());
        fixed[32..36].fill(0); // no comment, first disk
        fixed[42..46].fill(0); // at the start

        let mut directory = fixed.to_vec();
        directory.extend(record.name);
        directory.extend(extra);
        let size = directory.len() as u32;
        // Behind an entry of 4 GB or more the position doesn't fit, and a zip64 end record is needed.
        let far = entry >= u32::MAX.into();
        if far {
            let end = entry + u64::from(size);
            directory.extend(END_64);
            directory.extend((END_64_LEN as u64 - 12).to_le_bytes());
            directory.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            for value in [1, 1, size.into(), entry] {
                directory.extend(value.to_le_bytes());
            }
            directory.extend(LOCATOR_64);
            directory.extend([0; 4]);
            directory.extend(end.to_le_bytes());
            directory.extend([1, 0, 0, 0]);
        }
        directory.extend(END);
        directory.extend([0, 0, 0, 0, 1, 0, 1, 0]);
        directory.extend(size.to_le_bytes());
        directory.extend(if far { u32::MAX } else { entry as u32 }.to_le_bytes());
        directory.extend([0, 0]);
        Ok(Self {
            source: source.clone(),
            start: item.at,
            entry,
            directory,
        })
    }
}

impl Source for Alone {
    fn len(&self) -> u64 {
        self.entry + self.directory.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(offset) = offset.checked_sub(self.entry) {
            return self.directory.read_at(offset, buf);
        }
        let n = usize::try_from(self.entry - offset).map_or(buf.len(), |left| left.min(buf.len()));
        self.source.read_at(self.start + offset, &mut buf[..n])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{error::is_damaged, tree::Node};
    use bex_core::ErrorKind;
    use std::io::Write;

    /// Writes zips that no honest program would.
    #[derive(Default)]
    pub struct Raw {
        pub bytes: Vec<u8>,
        directory: Vec<u8>,
        entries: u16,
    }

    #[derive(Clone, Default)]
    pub struct RawEntry<'a> {
        pub name: &'a [u8],
        pub data: &'a [u8],
        pub flags: u16,
        pub extra: &'a [u8],
        /// The system that made it, and its attributes.
        pub made_by: u8,
        pub attributes: u32,
        /// Lies about its size.
        pub size: Option<u32>,
        pub stored: bool,
        /// Uses the data of the entry that starts here.
        pub at: Option<u32>,
    }

    pub fn deflate(data: &[u8]) -> Vec<u8> {
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    impl Raw {
        pub fn add(&mut self, entry: RawEntry<'_>) -> u32 {
            let packed = if entry.stored {
                entry.data.into()
            } else {
                deflate(entry.data)
            };
            let at = entry.at.unwrap_or(self.bytes.len() as u32);
            let mut shared = Vec::new();
            shared.extend([20, 0]);
            shared.extend(entry.flags.to_le_bytes());
            shared.extend(if entry.stored { [0, 0] } else { [8, 0] });
            shared.extend([0x4F, 0x72, 0x63, 0x5D]); // 3 November 2026, 14:18:30
            shared.extend(crc32fast::hash(entry.data).to_le_bytes());
            shared.extend((packed.len() as u32).to_le_bytes());
            shared.extend(entry.size.unwrap_or(entry.data.len() as u32).to_le_bytes());
            shared.extend((entry.name.len() as u16).to_le_bytes());
            if entry.at.is_none() {
                self.bytes.extend(LOCAL);
                self.bytes.extend(&shared);
                self.bytes.extend([0, 0]);
                self.bytes.extend(entry.name);
                self.bytes.extend(&packed);
            }
            self.directory.extend(CENTRAL);
            self.directory.extend([20, entry.made_by]);
            self.directory.extend(&shared);
            self.directory
                .extend((entry.extra.len() as u16).to_le_bytes());
            self.directory.extend([0; 6]);
            self.directory.extend(entry.attributes.to_le_bytes());
            self.directory.extend(at.to_le_bytes());
            self.directory.extend(entry.name);
            self.directory.extend(entry.extra);
            self.entries += 1;
            at
        }

        pub fn file(mut self, name: &str, data: &[u8]) -> Self {
            self.add(RawEntry {
                name: name.as_bytes(),
                data,
                ..RawEntry::default()
            });
            self
        }

        pub fn finish(mut self) -> Vec<u8> {
            let at = self.bytes.len() as u32;
            self.bytes.extend(&self.directory);
            self.bytes.extend(END);
            self.bytes.extend([0; 4]);
            self.bytes.extend(self.entries.to_le_bytes());
            self.bytes.extend(self.entries.to_le_bytes());
            self.bytes
                .extend((self.directory.len() as u32).to_le_bytes());
            self.bytes.extend(at.to_le_bytes());
            self.bytes.extend([0, 0]);
            self.bytes
        }
    }

    pub fn list(bytes: Vec<u8>, encoding: Option<Encoding>) -> (Arc<dyn Source>, Contents) {
        let source: Arc<dyn Source> = Arc::new(bytes);
        let contents = read(&*source, encoding, &Cancel::new()).unwrap();
        (source, contents)
    }

    fn paths(contents: &Contents) -> Vec<String> {
        let items = 0..contents.tree.items.len() as u32;
        items.map(|id| contents.tree.path(Node::Item(id))).collect()
    }

    pub fn unpack(
        source: &Arc<dyn Source>,
        item: &Item,
        password: Option<&str>,
    ) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let password = password.map(Secret::new);
        with_reader(source, item, password.as_ref(), &mut |reader| {
            data.clear();
            reader.read_to_end(&mut data).map_err(from_decoder)?;
            Ok(())
        })?;
        Ok(data)
    }

    #[test]
    fn all_methods_and_both_encryptions() {
        use zip::{
            AesMode, CompressionMethod as M, unstable::write::FileOptionsExt,
            write::SimpleFileOptions,
        };
        let data: Vec<u8> = (0..200_000u32)
            .flat_map(|i| (i / 5 % 977).to_le_bytes())
            .collect();
        // The crate only reads the others, Deflate64 and LZMA.
        let methods = [M::Stored, M::Deflated, M::Bzip2, M::Xz, M::Ppmd];
        let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for method in methods {
            let options = SimpleFileOptions::default().compression_method(method);
            for (kind, options) in [
                ("plain", options),
                ("aes", options.with_aes_encryption(AesMode::Aes256, "bex")),
                ("old", options.with_deprecated_encryption(b"bex").unwrap()),
            ] {
                writer
                    .start_file(format!("{method:?}/{kind}"), options)
                    .unwrap();
                writer.write_all(&data).unwrap();
            }
        }
        let (source, contents) = list(writer.finish().unwrap().into_inner(), None);
        assert_eq!(contents.tree.items.len(), 15);
        assert!(contents.encrypted && contents.encoding.is_none() && contents.problems.is_empty());
        for (path, item) in paths(&contents).iter().zip(&contents.tree.items) {
            assert_eq!(item.size, data.len() as u64);
            assert!(
                unpack(&source, item, Some("bex")).unwrap() == data,
                "{path}"
            );
            if path.ends_with("plain") {
                assert!(unpack(&source, item, None).unwrap() == data);
                continue;
            }
            for wrong in [None, Some("wrong"), Some("")] {
                let error = unpack(&source, item, wrong).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Auth, "{path} {wrong:?} {error:?}");
            }
        }
    }

    #[test]
    fn zstd_entries() {
        let data = b"some text, some more text, and the same text again".repeat(500);
        let mut raw = Raw::default();
        let packed = crate::format::tests::pack(crate::format::Codec::Zstd, &data);
        raw.add(RawEntry {
            name: b"a",
            data: &packed,
            stored: true,
            ..Default::default()
        });
        let mut bytes = raw.finish();
        // Both headers: method, checksum, size.
        for (at, base) in [(0, 8), (LOCAL_LEN + 1 + packed.len(), 10)] {
            bytes[at + base] = ZSTD as u8;
            bytes[at + base + 6..][..4].copy_from_slice(&crc32fast::hash(&data).to_le_bytes());
            bytes[at + base + 14..][..4].copy_from_slice(&(data.len() as u32).to_le_bytes());
        }
        let (source, contents) = list(bytes, None);
        assert!(unpack(&source, &contents.tree.items[0], None).unwrap() == data);
    }

    #[test]
    fn hebrew_names() {
        let hebrew = |bytes: &'static [u8]| RawEntry {
            name: bytes,
            data: b"1",
            ..Default::default()
        };
        let mut raw = Raw::default();
        // "חשבונית.txt" and "תמונות/קיץ.jpg", as DOS wrote them.
        raw.add(hebrew(b"\x87\x99\x81\x85\x90\x89\x9A.txt"));
        raw.add(hebrew(b"\x9A\x8E\x85\x90\x85\x9A/\x97\x89\x95.jpg"));
        // A name that says it is UTF-8 is not touched by the choice.
        raw.add(RawEntry {
            flags: UTF_8,
            name: "שלום".as_bytes(),
            ..Default::default()
        });
        // Unicode Path.
        let plain = b"\x99.txt";
        let mut extra = vec![0x75, 0x70, 5 + 6, 0, 1];
        extra.extend(crc32fast::hash(plain).to_le_bytes());
        extra.extend("ש.txt".as_bytes());
        raw.add(RawEntry {
            name: plain,
            extra: &extra,
            ..Default::default()
        });
        let bytes = raw.finish();

        let names = ["חשבונית.txt", "תמונות/קיץ.jpg", "שלום", "ש.txt"];
        let (_, contents) = list(bytes.clone(), None);
        assert_eq!(paths(&contents), names);
        assert_eq!(contents.encoding, Some(Encoding::HEBREW_DOS));
        let (_, contents) = list(bytes, Some(Encoding::WESTERN_DOS));
        assert_eq!(paths(&contents)[0], "çÖüàÉëÜ.txt");
        assert_eq!(paths(&contents)[2..], names[2..]);
        assert_eq!(contents.encoding, Some(Encoding::WESTERN_DOS));
    }

    /// The list in the preview has the second name, and opens and drags by it.
    #[test]
    fn names_are_the_ones_that_the_preview_shows() {
        let mut raw = Raw::default();
        for (plain, unicode, version) in [("a.txt", "b.txt", 1), ("b.txt", "a.txt", 2)] {
            let mut extra = vec![0x75, 0x70, 5 + 5, 0, version];
            extra.extend(crc32fast::hash(plain.as_bytes()).to_le_bytes());
            extra.extend(unicode.as_bytes());
            raw.add(RawEntry {
                name: plain.as_bytes(),
                extra: &extra,
                ..Default::default()
            });
        }
        let bytes = raw.finish();
        let (_, contents) = list(bytes.clone(), None);
        assert_eq!(paths(&contents), ["b.txt", "a.txt"]);
        let other = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let shown = (0..2).map(|at| other.by_index_data(at).unwrap().name_raw().to_vec());
        assert_eq!(shown.collect::<Vec<_>>(), [b"b.txt", b"a.txt"]);
    }

    #[test]
    fn what_records_say() {
        let mut raw = Raw {
            bytes: b"MZ a program in front".to_vec(),
            ..Raw::default()
        };
        let ntfs: &[u8] = &[
            0x0A, 0, 32, 0, 0, 0, 0, 0, 1, 0, 24, 0, 0x00, 0x40, 0x6D, 0x25, 0xEB, 0x53, 0xBF,
            0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let unix: &[u8] = &[0x55, 0x54, 5, 0, 1, 0x80, 0x43, 0x6D, 0x38];
        for (name, extra, made_by, attributes) in [
            ("ntfs", ntfs, 0, 0x21),
            ("unix", unix, 3, 0o100_444 << 16),
            ("link", b"", 3, 0o120_777 << 16),
            ("folder", b"", 3, 0o040_755 << 16),
            ("dosfolder", b"", 0, 0x12),
            ("dos", b"\x01\x00\xFF\xFFbroken", 11, 0x26),
            ("slash/", b"", 0, 0),
        ] {
            raw.add(RawEntry {
                name: name.as_bytes(),
                extra,
                made_by,
                attributes,
                ..Default::default()
            });
        }
        let (source, contents) = list(raw.finish(), None);
        let tree = &contents.tree;
        assert_eq!(paths(&contents), ["ntfs", "unix", "link", "dos"]);
        assert_eq!(tree.folders.len(), 4);
        let [ntfs, unix, link, dos] = &tree.items[..] else {
            panic!()
        };
        assert_eq!(ntfs.stamp.time().unix_seconds(), Some(946_684_800));
        assert_eq!(ntfs.attrs, Attrs::READ_ONLY);
        assert_eq!(unix.stamp.time().unix_seconds(), Some(946_684_800));
        assert_eq!(unix.attrs, Attrs::empty());
        assert_eq!(link.what, What::Link);
        assert!(matches!(dos.stamp, Stamp::Dos { .. }));
        assert_eq!(dos.attrs, Attrs::HIDDEN | Attrs::SYSTEM);
        assert_eq!(tree.folders[2].attrs, Attrs::HIDDEN);
        assert_eq!(unpack(&source, dos, None).unwrap(), b"");
    }

    #[test]
    fn damaged_archives() {
        let whole = Raw::default()
            .file("a.txt", b"hello hello hello")
            .file("b.txt", &[7; 5000])
            .finish();
        let source = |bytes: &[u8]| -> Arc<dyn Source> { Arc::new(bytes.to_vec()) };
        let read = |bytes: &[u8]| read(&*source(bytes), None, &Cancel::new());
        for cut in 0..whole.len() {
            assert!(is_damaged(&read(&whole[..cut]).err().unwrap()), "{cut}");
        }
        // Whatever is flipped, nothing panics, and what comes out is right or an error.
        for at in 0..whole.len() {
            for bit in [0x01, 0x80, 0xFF] {
                let mut bytes = whole.clone();
                bytes[at] ^= bit;
                let source = source(&bytes);
                let Ok(contents) = super::read(&*source, None, &Cancel::new()) else {
                    continue;
                };
                for item in &contents.tree.items {
                    if let Ok(data) = unpack(&source, item, Some("x")) {
                        assert!(
                            data.is_empty() || data == b"hello hello hello" || data == [7; 5000]
                        );
                    }
                }
            }
        }
        // Appended garbage, and a comment that looks like an end.
        let mut longer = whole.clone();
        longer.extend(b"garbage");
        assert_eq!(read(&longer).unwrap().tree.items.len(), 2);
        // One record broken: the ones before it are still there.
        let second = whole.windows(4).rposition(|w| w == CENTRAL).unwrap();
        let mut broken = whole;
        broken[second] = 0;
        let contents = read(&broken).unwrap();
        assert!(contents.incomplete && contents.tree.items.len() == 1);
        assert_eq!(contents.problems.list.len(), 1);
    }

    #[test]
    fn large_and_many() {
        // The crate writes zip64 records for more than 65,535 entries.
        let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .large_file(true);
        for i in 0..70_000 {
            writer
                .start_file(format!("folder {}/{i}.txt", i / 1000), options)
                .unwrap();
        }
        writer.write_all(b"last").unwrap();
        let mut bytes = b"in front".to_vec();
        bytes.extend(writer.finish().unwrap().into_inner());
        let (source, contents) = list(bytes, None);
        assert_eq!(contents.tree.items.len(), 70_000);
        assert_eq!(contents.tree.folders.len(), 71);
        assert!(!contents.incomplete);
        let last = contents.tree.items.last().unwrap();
        assert_eq!(unpack(&source, last, None).unwrap(), b"last");
    }

    #[test]
    fn an_entry_beyond_four_gigabytes() {
        // Zeros that nobody stores, between the header and the directory.
        struct Holes(Vec<u8>, u64, Vec<u8>);
        impl Source for Holes {
            fn len(&self) -> u64 {
                self.1 + self.2.len() as u64
            }
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(offset) = offset.checked_sub(self.1) {
                    return self.2.read_at(offset, buf);
                }
                let n = buf.len().min((self.1 - offset) as usize);
                buf[..n].fill(0);
                self.0.read_at(offset, &mut buf[..n])?;
                Ok(n)
            }
        }
        let size = 5u64 << 30;
        let mut raw = Raw::default();
        let mut extra = vec![1, 0, 16, 0];
        extra.extend([size.to_le_bytes(), size.to_le_bytes()].concat());
        raw.add(RawEntry {
            name: b"big",
            size: Some(u32::MAX),
            extra: &extra,
            stored: true,
            ..Default::default()
        });
        let mut whole = raw.finish();
        let mut directory = whole.split_off(33);
        directory[20..24].fill(0xFF);
        let end = directory.len() - 6;
        directory[end..end + 4].fill(0xFF);
        let position = 33 + size;
        let tail = directory.split_off(directory.len() - END_LEN);
        let records = directory.len() as u64;
        directory.extend(END_64);
        directory.extend(
            [
                [44, 0, 0, 0, 0, 0, 0, 0],
                [45, 0, 45, 0, 0, 0, 0, 0],
                [0; 8],
            ]
            .concat()[..20]
                .iter(),
        );
        for value in [1, 1, records, position] {
            directory.extend(value.to_le_bytes());
        }
        directory.extend(LOCATOR_64);
        directory.extend([0; 4]);
        directory.extend((position + records).to_le_bytes());
        directory.extend([1, 0, 0, 0]);
        directory.extend(tail);
        let source: Arc<dyn Source> = Arc::new(Holes(whole, position, directory));
        let contents = read(&*source, None, &Cancel::new()).unwrap();
        let item = &contents.tree.items[0];
        assert_eq!((item.size, item.packed, item.at), (size, size, 0));
        // The start is enough: the crate has to accept the archive we make for it.
        let alone = Arc::new(Alone::new(&source, item).unwrap());
        let config = Config {
            archive_offset: ArchiveOffset::Known(0),
        };
        let mut archive = ZipArchive::with_config(config, Section::all(alone)).unwrap();
        let mut reader = archive.by_index(0).unwrap();
        assert_eq!(reader.size(), size);
        let mut start = [1; 100];
        reader.read_exact(&mut start).unwrap();
        assert_eq!(start, [0; 100]);
    }
}
