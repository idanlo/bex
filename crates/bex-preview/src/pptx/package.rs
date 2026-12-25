//! The zip container of an Office file, read one part at a time.
//!
//! Opening reads the central directory at the end of the file and nothing else, so a 300 MB deck opens as fast as a
//! small one. A part is then one read at a known place: one range request when the deck is in S3. That is why this
//! does not go through the `zip` crate, which asks for local headers separately and needs exclusive access to read.

use std::{collections::HashMap, io::Read, sync::Arc};

use flate2::read::DeflateDecoder;

use crate::api::{ByteSource, Cancel, Fail};

/// No single part may unpack to more than this (docs/research/preview.md, 7.5).
const MAX_PART: u64 = 512 << 20;
/// A central directory larger than this is not a slide deck's.
const MAX_DIRECTORY: u64 = 64 << 20;
/// How much more than it says a part may unpack to. Whoever unpacks parts at the same time goes by what they say, so one
/// that lies must end soon; a program that writes a wrong size for a part of ordinary size is forgiven.
const FORGIVEN: u64 = 16 << 20;
/// Read from the end of the file in one go. Covers the end record with its longest comment, and the whole directory
/// of all but huge decks.
const TAIL: u64 = 66 * 1024;

/// Where a part is in the file.
#[derive(Clone, Copy, Debug)]
struct Entry {
    header: u64,
    name_len: u16,
    packed: u64,
    size: u64,
    method: u16,
    encrypted: bool,
}

/// An open container.
pub struct Package {
    source: Arc<dyn ByteSource>,
    /// By lower-case name: part names do not depend on case.
    entries: HashMap<Box<str>, Entry>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

impl Package {
    /// Reads the list of parts. `Damaged` if this is not a zip file, or one that was cut short.
    pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Package, Fail> {
        let len = source.len();
        let tail_at = len.saturating_sub(TAIL);
        let tail = source.read_up_to(tail_at, TAIL as usize, cancel)?;
        let end = (0..tail.len().saturating_sub(21))
            .rev()
            .find(|&at| tail[at..].starts_with(b"PK\x05\x06"))
            .ok_or(Fail::Damaged)?;
        let mut count = u64::from(u16_at(&tail, end + 10).ok_or(Fail::Damaged)?);
        let mut size = u64::from(u32_at(&tail, end + 12).ok_or(Fail::Damaged)?);
        let mut start = u64::from(u32_at(&tail, end + 16).ok_or(Fail::Damaged)?);
        // Zip64: the real numbers are in a record that a locator just before the end record points to.
        if (count == 0xFFFF || size == 0xFFFF_FFFF || start == 0xFFFF_FFFF)
            && let Some(locator) = end.checked_sub(20)
            && tail[locator..].starts_with(b"PK\x06\x07")
        {
            let at = u64_at(&tail, locator + 8).ok_or(Fail::Damaged)?;
            let record = source.read_up_to(at, 56, cancel)?;
            if !record.starts_with(b"PK\x06\x06") {
                return Err(Fail::Damaged);
            }
            count = u64_at(&record, 32).ok_or(Fail::Damaged)?;
            size = u64_at(&record, 40).ok_or(Fail::Damaged)?;
            start = u64_at(&record, 48).ok_or(Fail::Damaged)?;
        }
        if size > MAX_DIRECTORY || start.checked_add(size).is_none_or(|end| end > len) {
            return Err(Fail::Damaged);
        }
        let from_tail = start
            .checked_sub(tail_at)
            .and_then(|at| tail.get(at as usize..at as usize + size as usize));
        let read;
        let directory = match from_tail {
            Some(directory) => directory,
            None => {
                read = source.read_up_to(start, size as usize, cancel)?;
                &read[..]
            }
        };
        let entries = parse_directory(directory, count).ok_or(Fail::Damaged)?;
        Ok(Package { source, entries })
    }

    /// Whether there is a part of this name.
    pub fn has(&self, name: &str) -> bool {
        self.entry(name).is_some()
    }

    /// How large a part is, packed or unpacked, whichever is more. `None` if it isn't there or can't be read.
    pub fn size(&self, name: &str) -> Option<u64> {
        let entry = self.entry(name).filter(|entry| !entry.encrypted)?;
        Some(entry.size.max(entry.packed))
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        let name = name.trim_start_matches('/').to_ascii_lowercase();
        self.entries.get(&*name)
    }

    /// A part's bytes. `Damaged` if it is missing or does not unpack.
    pub fn read(&self, name: &str, cancel: &Cancel) -> Result<Vec<u8>, Fail> {
        let entry = *self.entry(name).ok_or(Fail::Damaged)?;
        if entry.encrypted {
            return Err(Fail::Encrypted);
        }
        if entry.size > MAX_PART || entry.packed > MAX_PART {
            return Err(Fail::TooLarge(entry.size));
        }
        // The local header repeats the name and may add fields of its own, usually none and rarely more than a few
        // bytes. Guess, and read the rest if the guess was short.
        const SLACK: usize = 64;
        let head = 30 + usize::from(entry.name_len);
        let packed = entry.packed as usize;
        let mut raw = self
            .source
            .read_up_to(entry.header, head + SLACK + packed, cancel)?;
        if !raw.starts_with(b"PK\x03\x04") {
            return Err(Fail::Damaged);
        }
        let name_len = usize::from(u16_at(&raw, 26).ok_or(Fail::Damaged)?);
        let extra_len = usize::from(u16_at(&raw, 28).ok_or(Fail::Damaged)?);
        let data = 30 + name_len + extra_len;
        if raw.len() < data + packed {
            let missing = data + packed - raw.len();
            let more = self
                .source
                .read_up_to(entry.header + raw.len() as u64, missing, cancel)?;
            raw.extend(more);
        }
        let raw = raw.get(data..data + packed).ok_or(Fail::Damaged)?;
        match entry.method {
            0 => Ok(raw.to_vec()),
            8 => inflate(raw, entry.size, cancel),
            _ => Err(Fail::Unsupported),
        }
    }

    /// Bytes this holds.
    pub fn byte_len(&self) -> usize {
        self.entries.capacity() * (size_of::<Entry>() + size_of::<Box<str>>() + 32)
    }
}

fn parse_directory(mut bytes: &[u8], count: u64) -> Option<HashMap<Box<str>, Entry>> {
    let mut entries = HashMap::with_capacity(count.min(100_000) as usize);
    while bytes.starts_with(b"PK\x01\x02") {
        let flags = u16_at(bytes, 8)?;
        let method = u16_at(bytes, 10)?;
        let mut packed = u64::from(u32_at(bytes, 20)?);
        let mut size = u64::from(u32_at(bytes, 24)?);
        let name_len = u16_at(bytes, 28)?;
        let extra_len = usize::from(u16_at(bytes, 30)?);
        let comment_len = usize::from(u16_at(bytes, 32)?);
        let mut header = u64::from(u32_at(bytes, 42)?);
        let name = bytes.get(46..46 + usize::from(name_len))?;
        let extra_at = 46 + usize::from(name_len);
        let mut extra = bytes.get(extra_at..extra_at + extra_len)?;
        // Zip64 sizes, present only for the fields that overflowed, in this order.
        while let (Some(id), Some(len)) = (u16_at(extra, 0), u16_at(extra, 2)) {
            let Some(mut field) = extra.get(4..4 + usize::from(len)) else {
                break;
            };
            if id == 1 {
                for value in [&mut size, &mut packed, &mut header] {
                    if *value == 0xFFFF_FFFF
                        && let Some(real) = u64_at(field, 0)
                    {
                        *value = real;
                        field = &field[8..];
                    }
                }
            }
            extra = &extra[4 + usize::from(len)..];
        }
        // Some writers use backslashes, against the standard. PowerPoint opens those files.
        let name = String::from_utf8_lossy(name)
            .replace('\\', "/")
            .to_ascii_lowercase();
        entries.insert(
            name.trim_start_matches('/').into(),
            Entry {
                header,
                name_len,
                packed,
                size,
                method,
                encrypted: flags & 1 != 0,
            },
        );
        bytes = bytes.get(extra_at + extra_len + comment_len..)?;
    }
    (!entries.is_empty()).then_some(entries)
}

fn inflate(raw: &[u8], size: u64, cancel: &Cancel) -> Result<Vec<u8>, Fail> {
    // The size is what the file claims. Deflate cannot pack tighter than about 1030 to 1.
    let expected = size.min(raw.len() as u64 * 1040);
    let mut out = Vec::with_capacity(expected as usize);
    let mut decoder = DeflateDecoder::new(raw);
    loop {
        if cancel.is_cancelled() {
            return Err(Fail::Cancelled);
        }
        let before = out.len();
        (&mut decoder)
            .take(1 << 20)
            .read_to_end(&mut out)
            .map_err(|_| Fail::Damaged)?;
        if out.len() as u64 > size.saturating_add(FORGIVEN).min(MAX_PART) {
            return Err(Fail::Blocked("limit"));
        }
        if out.len() == before {
            return Ok(out);
        }
    }
}

/// One link from a part to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rel {
    pub id: Box<str>,
    /// The last segment of the type's address: `"slideLayout"`, `"image"`.
    pub kind: Box<str>,
    /// The part it leads to. For an external link the address as written, which is never opened.
    pub target: Arc<str>,
    pub external: bool,
}

/// Where the relationships of a part are kept.
pub fn rels_name(part: &str) -> String {
    let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
    if folder.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{folder}/_rels/{file}.rels")
    }
}

/// The part a relationship target names, seen from `part`.
pub fn resolve(part: &str, target: &str) -> String {
    let target = percent_decoded(target.split('#').next().unwrap_or(""));
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_owned();
    }
    let mut segments: Vec<&str> = part.split('/').collect();
    segments.pop();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            name => segments.push(name),
        }
    }
    segments.join("/")
}

fn percent_decoded(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::Write;

    use super::*;
    use crate::source::MemSource;

    /// A minimal zip writer, so that tests can make decks and break them in chosen places.
    pub fn zip(parts: &[(&str, &[u8])], packed: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, bytes) in parts {
            let header = out.len() as u32;
            let data = if packed {
                let mut encoder =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
                encoder.write_all(bytes).unwrap();
                encoder.finish().unwrap()
            } else {
                bytes.to_vec()
            };
            let method = if packed { 8u16 } else { 0 };
            let mut common = Vec::new();
            common.extend([20u8, 0, 0, 0]);
            common.extend(method.to_le_bytes());
            common.extend([0u8; 4]);
            common.extend(0u32.to_le_bytes()); // nobody checks the CRC
            common.extend((data.len() as u32).to_le_bytes());
            common.extend((bytes.len() as u32).to_le_bytes());
            common.extend((name.len() as u16).to_le_bytes());
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            // An extra field in the local header only, longer than the reader's guess.
            out.extend(100u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend([0u8; 100]);
            out.extend(&data);
            directory.extend(b"PK\x01\x02\x14\0");
            directory.extend(&common);
            directory.extend([0u8; 12]);
            directory.extend(header.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&directory);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend((parts.len() as u16).to_le_bytes());
        out.extend((parts.len() as u16).to_le_bytes());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    fn open(bytes: Vec<u8>) -> Result<Package, Fail> {
        Package::open(Arc::new(MemSource::new(bytes)), &Cancel::new())
    }

    #[test]
    fn reads_parts() {
        let long = b"x".repeat(3 << 20);
        for packed in [false, true] {
            let bytes = zip(
                &[
                    ("ppt/A.xml", b"<a/>"),
                    ("ppt\\b.bin", &long),
                    ("empty", b""),
                ],
                packed,
            );
            let package = open(bytes).unwrap();
            let read = |name| package.read(name, &Cancel::new());
            assert_eq!(read("/PPT/a.XML").unwrap(), b"<a/>");
            assert_eq!(read("ppt/b.bin").unwrap(), long);
            assert_eq!(read("empty").unwrap(), b"");
            assert!(package.has("ppt/a.xml") && !package.has("nope"));
            assert!(matches!(read("nope"), Err(Fail::Damaged)));
        }
    }

    #[test]
    fn a_part_that_lies_about_its_size_ends_soon() {
        let long = vec![0; 64 << 20];
        let lies = |size: u32| {
            let mut bytes = zip(&[("a.bin", &long)], true);
            let at = bytes.windows(4).rposition(|b| b == b"PK\x01\x02").unwrap();
            bytes[at + 24..at + 28].copy_from_slice(&size.to_le_bytes());
            let package = open(bytes).unwrap();
            package.read("a.bin", &Cancel::new())
        };
        assert!(matches!(lies(20_000), Err(Fail::Blocked("limit"))));
        // A little wrong is wrong but harmless, and so is saying too much.
        assert_eq!(lies(50 << 20).unwrap().len(), long.len());
        assert_eq!(lies(u32::MAX >> 3).unwrap().len(), long.len());
    }

    #[test]
    fn damage_is_an_error_not_a_crash() {
        let bytes = zip(&[("a.xml", b"<a>hello hello hello</a>")], true);
        assert!(open(vec![]).is_err());
        assert!(open(b"PK\x05\x06".to_vec()).is_err());
        // Cut anywhere, or with any one byte changed.
        for len in 0..bytes.len() {
            assert!(open(bytes[..len].to_vec()).is_err(), "cut at {len}");
        }
        for at in 0..bytes.len() {
            let mut broken = bytes.clone();
            broken[at] ^= 0xFF;
            if let Ok(package) = open(broken) {
                _ = package.read("a.xml", &Cancel::new());
            }
        }
    }

    #[test]
    fn links() {
        assert_eq!(
            rels_name("ppt/slides/slide1.xml"),
            "ppt/slides/_rels/slide1.xml.rels"
        );
        assert_eq!(rels_name(""), "_rels/.rels");
        let from = "ppt/slides/slide1.xml";
        assert_eq!(
            resolve(from, "../media/image%201.png"),
            "ppt/media/image 1.png"
        );
        assert_eq!(resolve(from, "/ppt/media/a.png"), "ppt/media/a.png");
        assert_eq!(resolve(from, "../../../../a.png"), "a.png");
        assert_eq!(resolve("", "ppt/presentation.xml"), "ppt/presentation.xml");
        assert_eq!(percent_decoded("a%2"), "a%2");
    }
}
