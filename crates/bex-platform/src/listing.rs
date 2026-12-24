//! Reads the buffers that `GetFileInformationByHandleEx` fills with directory entries.
//!
//! Kept free of Windows types, so that it is tested everywhere, and free of `unsafe`: every read is checked against
//! the buffer, whatever a file system driver wrote into it.
#![cfg_attr(not(windows), allow(dead_code))] // used by the Windows backend only

use bex_core::{
    entry::{Attrs, Entry, FileId, Kind, Time},
    name::Name,
};

/// Which structure the buffer holds. Offsets are in bytes and are compared with the real structures when compiling for
/// Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// `FILE_ID_EXTD_DIR_INFO`: with file id and reparse tag.
    Extended,
    /// `FILE_FULL_DIR_INFO`: works on every share, and has no id.
    Full,
}

pub const NEXT: usize = 0;
pub const CREATED: usize = 8;
pub const MODIFIED: usize = 24;
pub const SIZE: usize = 40;
pub const ALLOCATED: usize = 48;
pub const ATTRIBUTES: usize = 56;
pub const NAME_LENGTH: usize = 60;
/// Holds the reparse tag instead, for items that have one.
pub const EA_SIZE: usize = 64;
pub const FULL_NAME: usize = 68;
pub const EXTENDED_TAG: usize = 68;
pub const EXTENDED_ID: usize = 72;
pub const EXTENDED_NAME: usize = 88;

/// All entries in a buffer, without `.` and `..`. Stops at anything that makes no sense.
pub fn read(buffer: &[u8], class: Class) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(buffer.len() / 160); // about right for names of 30 characters
    each(buffer, class, &mut |entry| entries.push(entry));
    entries
}

/// The same one by one.
pub fn each(buffer: &[u8], class: Class, found: &mut dyn FnMut(Entry)) {
    let mut units = Vec::with_capacity(260);
    let mut at = 0;
    while let Some(record) = buffer.get(at..) {
        let Some((next, entry)) = read_one(record, class, &mut units) else {
            break;
        };
        if let Some(entry) = entry {
            found(entry);
        }
        if next == 0 {
            break;
        }
        at += next;
    }
}

/// Whether the listing says that a file with something in it takes nothing, and nothing says why.
///
/// Files that Windows compressed for its own `CompactOS`, or somebody with `compact /exe`, have their content in a
/// stream that isn't counted here. Some servers say 0 for everything.
pub fn is_unexplained(entry: &Entry) -> bool {
    let reasons = Attrs::SPARSE | Attrs::COMPRESSED | Attrs::DEHYDRATED | Attrs::REPARSE_POINT;
    entry.allocated == Some(0) && entry.size > 0 && !entry.attrs.intersects(reasons)
}

/// Whether the bytes on the disk may be from when the file was still empty.
///
/// NTFS writes them into the folder when the length of a file changes, but not when data later comes into a hole of a
/// sparse file, or into a compressed one that was given its length first.
pub fn may_be_old(entry: &Entry) -> bool {
    let Some(allocated) = entry.allocated.filter(|_| !entry.attrs.is_dehydrated()) else {
        return false;
    };
    entry.attrs.contains(Attrs::SPARSE) && allocated < entry.size
        || entry.attrs.contains(Attrs::COMPRESSED) && allocated == 0 && entry.size > 0
}

/// A number at an offset in what Windows filled. `None` if it isn't all in there.
fn bytes<const N: usize>(record: &[u8], at: usize) -> Option<[u8; N]> {
    record.get(at..at + N)?.try_into().ok()
}

pub fn u32_at(record: &[u8], at: usize) -> Option<u32> {
    bytes(record, at).map(u32::from_le_bytes)
}

pub fn i64_at(record: &[u8], at: usize) -> Option<i64> {
    bytes(record, at).map(i64::from_le_bytes)
}

/// The distance to the next record and this one's entry. The entry is `None` for `.` and `..`.
fn read_one(record: &[u8], class: Class, units: &mut Vec<u16>) -> Option<(usize, Option<Entry>)> {
    let next = u32_at(record, NEXT)? as usize;
    let attributes = u32_at(record, ATTRIBUTES)?;
    let length = u32_at(record, NAME_LENGTH)? as usize;
    let (name_at, tag, id) = match class {
        Class::Extended => {
            let id = u128::from_le_bytes(bytes(record, EXTENDED_ID)?);
            (
                EXTENDED_NAME,
                u32_at(record, EXTENDED_TAG)?,
                (id != 0).then(|| FileId::new(id)),
            )
        }
        Class::Full => (FULL_NAME, u32_at(record, EA_SIZE)?, None),
    };
    units.clear();
    let (name, _) = record.get(name_at..name_at + length)?.as_chunks::<2>();
    units.extend(name.iter().map(|&unit| u16::from_le_bytes(unit)));
    const DOT: u16 = b'.' as u16;
    if matches!(units[..], [] | [DOT] | [DOT, DOT]) {
        return Some((next, None));
    }
    let entry = Entry {
        name: Name::from_utf16(units),
        ..Facts {
            attributes,
            tag,
            size: i64_at(record, SIZE)?,
            allocated: Some(i64_at(record, ALLOCATED)?),
            modified: i64_at(record, MODIFIED)?,
            created: i64_at(record, CREATED)?,
            id,
        }
        .entry()
    };
    Some((next, Some(entry)))
}

/// What Windows reports about a file, in its own numbers.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub attributes: u32,
    pub tag: u32,
    pub size: i64,
    pub allocated: Option<i64>,
    pub modified: i64,
    pub created: i64,
    pub id: Option<FileId>,
}

impl Facts {
    /// The entry, without a name.
    pub fn entry(self) -> Entry {
        const DIRECTORY: u32 = 0x10;
        let folder = self.attributes & DIRECTORY != 0;
        let bytes = |n: i64| n.max(0) as u64;
        Entry {
            name: Name::default(),
            kind: if folder { Kind::Folder } else { Kind::File },
            size: if folder { 0 } else { bytes(self.size) },
            // What NTFS says for folders depends on who asks, and is next to nothing.
            allocated: self.allocated.filter(|_| !folder).map(bytes),
            modified: Time::from_filetime(self.modified),
            created: Time::from_filetime(self.created),
            attrs: Attrs::from_windows(self.attributes, self.tag),
            id: self.id,
            extra: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Builds records the way the kernel lays them out: each starts at a multiple of eight.
    fn build(class: Class, items: &[(&str, u32, u32, i64)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, (name, attributes, tag, size)) in items.iter().enumerate() {
            let start = out.len();
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let name_at = if class == Class::Extended {
                EXTENDED_NAME
            } else {
                FULL_NAME
            };
            out.resize(start + name_at, 0);
            let mut put = |at: usize, value: &[u8]| {
                out[start + at..start + at + value.len()].copy_from_slice(value)
            };
            put(CREATED, &1000i64.to_le_bytes());
            put(MODIFIED, &2000i64.to_le_bytes());
            put(SIZE, &size.to_le_bytes());
            put(ALLOCATED, &(size + 1).to_le_bytes());
            put(ATTRIBUTES, &attributes.to_le_bytes());
            put(NAME_LENGTH, &(name.len() as u32).to_le_bytes());
            put(EA_SIZE, &tag.to_le_bytes());
            if class == Class::Extended {
                put(EXTENDED_TAG, &tag.to_le_bytes());
                put(EXTENDED_ID, &(index as u128 + 1).to_le_bytes());
            }
            out.extend_from_slice(&name);
            if index + 1 < items.len() {
                out.resize(out.len().next_multiple_of(8), 0);
                let next = (out.len() - start) as u32;
                out[start..start + 4].copy_from_slice(&next.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn both_layouts() {
        let items = [
            (".", 0x10, 0, 0),
            ("..", 0x10, 0, 0),
            ("dir", 0x10, 0, 4096),
            ("ü.txt", 0x20, 0, 77),
            ("link", 0x410, 0xA000_0003, 0),
        ];
        for class in [Class::Extended, Class::Full] {
            let entries = read(&build(class, &items), class);
            let names: Vec<_> = entries
                .iter()
                .map(|e| e.name.display().into_owned())
                .collect();
            assert_eq!(names, ["dir", "ü.txt", "link"], "{class:?}");
            assert_eq!((entries[0].kind, entries[0].size), (Kind::Folder, 0));
            assert_eq!((entries[1].kind, entries[1].size), (Kind::File, 77));
            assert_eq!(
                (entries[0].allocated, entries[1].allocated),
                (None, Some(78))
            );
            assert_eq!(entries[1].modified.filetime(), 2000);
            assert_eq!(entries[1].created.filetime(), 1000);
            assert!(entries[2].attrs.contains(Attrs::JUNCTION));
            assert_eq!(
                entries[1].id.map(FileId::get),
                (class == Class::Extended).then_some(4)
            );
        }
    }

    #[test]
    fn numbers_that_need_another_look() {
        let file = |attributes: u32, size: i64, allocated: i64| {
            Facts {
                attributes,
                tag: 0,
                size,
                allocated: Some(allocated),
                modified: 0,
                created: 0,
                id: None,
            }
            .entry()
        };
        let doubts = |entry: Entry| (is_unexplained(&entry), may_be_old(&entry));
        // Attributes: archive, folder, sparse, compressed, reparse point, offline, recall on data access.
        assert_eq!(doubts(file(0x20, 9000, 12288)), (false, false));
        assert_eq!(doubts(file(0x20, 0, 0)), (false, false));
        assert_eq!(doubts(file(0x20, 9000, 0)), (true, false));
        assert_eq!(doubts(file(0x10, 9000, 0)), (false, false));
        assert_eq!(doubts(file(0x220, 90_000, 0)), (false, true));
        assert_eq!(doubts(file(0x220, 90_000, 65536)), (false, true));
        assert_eq!(doubts(file(0x220, 90_000, 131_072)), (false, false));
        assert_eq!(doubts(file(0x820, 90_000, 4096)), (false, false));
        assert_eq!(doubts(file(0x820, 90_000, 0)), (false, true));
        assert_eq!(doubts(file(0x420, 90_000, 0)), (false, false));
        // Only in the cloud. What takes nothing there is right, and it is best left alone.
        assert_eq!(doubts(file(0x40_1620, 90_000, 0)), (false, false));
    }

    #[test]
    fn a_name_that_leaves_the_buffer_ends_the_reading() {
        let mut buffer = build(Class::Full, &[("aaaa", 0x20, 0, 1), ("bbbb", 0x20, 0, 1)]);
        buffer.pop();
        assert_eq!(read(&buffer, Class::Full).len(), 1);
        assert_eq!(read(&[], Class::Full).len(), 0);
    }

    proptest! {
        #[test]
        fn garbage_is_survived(buffer in proptest::collection::vec(any::<u8>(), 0..600), small in any::<bool>()) {
            let mut buffer = buffer;
            if small && buffer.len() > 64 {
                buffer[1..4].fill(0); // makes the first distance and length plausible
                buffer[NAME_LENGTH + 1..NAME_LENGTH + 4].fill(0);
            }
            read(&buffer, Class::Full);
            read(&buffer, Class::Extended);
        }
    }
}
