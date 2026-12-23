//! The items of one folder, one array per field, shared between the model and every snapshot.

use std::sync::Arc;

use crate::{
    entry::{Attrs, Entry, FileId, Kind, Time},
    name::NameRef,
};

/// The identity of an item for as long as its folder is open.
///
/// Slots are handed out in the order items arrive, counting from 0, and are never used again. Sorting, filtering and
/// renaming don't change them, so selection, focus and caches use slots and never row numbers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Slot(pub(super) u32);

impl Slot {
    /// The number, for a `Vec` with something extra per item, such as the folder a search result is in.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

const CHUNK_BITS: u32 = 12;
const CHUNK: usize = 1 << CHUNK_BITS;

/// Append-only columns in chunks of 4,096 items.
///
/// A snapshot holds the same chunks as the model. When the model changes a chunk that a snapshot still uses, it copies
/// that one chunk first (`Arc::make_mut`). Publishing therefore costs one pointer per 4,096 items, and a change in a
/// folder of any size copies a few hundred kilobytes at most.
#[derive(Clone, Default)]
pub(super) struct Entries {
    chunks: Vec<Arc<Chunk>>,
    len: u32,
}

#[derive(Clone, Default)]
struct Chunk {
    names: Vec<u8>,
    name_at: Vec<(u32, u32)>,
    kind: Vec<Kind>,
    flags: Vec<u8>,
    file_type: Vec<u32>,
    attrs: Vec<Attrs>,
    size: Vec<u64>,
    modified: Vec<Time>,
    created: Vec<Time>,
    /// Empty while no item of the chunk has an id, which is the case on many shares and in S3.
    id: Vec<Option<FileId>>,
}

const LIVE: u8 = 1;
const SIZE_KNOWN: u8 = 2;

impl Entries {
    /// Number of slots handed out so far, removed items included.
    pub fn slots(&self) -> u32 {
        self.len
    }

    pub fn contains(&self, slot: Slot) -> bool {
        slot.0 < self.len
    }

    fn at(&self, slot: Slot) -> (&Chunk, usize) {
        (
            &self.chunks[(slot.0 >> CHUNK_BITS) as usize],
            slot.0 as usize & (CHUNK - 1),
        )
    }

    fn at_mut(&mut self, slot: Slot) -> (&mut Chunk, usize) {
        (
            Arc::make_mut(&mut self.chunks[(slot.0 >> CHUNK_BITS) as usize]),
            slot.0 as usize & (CHUNK - 1),
        )
    }

    /// Adds an item. `None` when all 4 billion slots are used.
    pub fn push(&mut self, entry: &Entry, file_type: u32) -> Option<Slot> {
        let slot = Slot(self.len);
        self.len = self.len.checked_add(1)?;
        if slot.0 as usize & (CHUNK - 1) == 0 {
            self.chunks.push(Arc::default());
        }
        let (chunk, at) = self.at_mut(slot);
        let start = chunk.names.len() as u32;
        chunk.names.extend_from_slice(entry.name.as_bytes());
        chunk
            .name_at
            .push((start, entry.name.as_bytes().len() as u32));
        chunk.kind.push(entry.kind);
        chunk.flags.push(LIVE | size_flag(entry));
        chunk.file_type.push(file_type);
        chunk.attrs.push(entry.attrs);
        chunk.size.push(entry.size);
        chunk.modified.push(entry.modified);
        chunk.created.push(entry.created);
        if !chunk.id.is_empty() || entry.id.is_some() {
            chunk.id.resize(at, None);
            chunk.id.push(entry.id);
        }
        Some(slot)
    }

    /// Replaces everything about an item but its slot. A folder size that was counted earlier stays.
    pub fn update(&mut self, slot: Slot, entry: &Entry, file_type: u32) {
        let renamed = self.name(slot).as_bytes() != entry.name.as_bytes();
        let (chunk, at) = self.at_mut(slot);
        if renamed {
            // The old name's bytes stay behind in the buffer. Renaming is rare enough for that.
            let start = chunk.names.len() as u32;
            chunk.names.extend_from_slice(entry.name.as_bytes());
            chunk.name_at[at] = (start, entry.name.as_bytes().len() as u32);
        }
        chunk.kind[at] = entry.kind;
        chunk.file_type[at] = file_type;
        chunk.attrs[at] = entry.attrs;
        if size_flag(entry) != 0 {
            chunk.size[at] = entry.size;
            chunk.flags[at] |= SIZE_KNOWN;
        }
        chunk.modified[at] = entry.modified;
        chunk.created[at] = entry.created;
        if entry.id.is_some() || !chunk.id.is_empty() {
            chunk.id.resize(chunk.kind.len(), None);
            chunk.id[at] = entry.id.or(chunk.id[at]);
        }
    }

    pub fn set_folder_size(&mut self, slot: Slot, size: Option<u64>) {
        let (chunk, at) = self.at_mut(slot);
        chunk.size[at] = size.unwrap_or(0);
        chunk.flags[at] =
            chunk.flags[at] & !SIZE_KNOWN | if size.is_some() { SIZE_KNOWN } else { 0 };
    }

    pub fn remove(&mut self, slot: Slot) {
        let (chunk, at) = self.at_mut(slot);
        chunk.flags[at] &= !LIVE;
    }

    pub fn is_live(&self, slot: Slot) -> bool {
        let (chunk, at) = self.at(slot);
        chunk.flags[at] & LIVE != 0
    }

    pub fn name(&self, slot: Slot) -> NameRef<'_> {
        let (chunk, at) = self.at(slot);
        let (start, len) = chunk.name_at[at];
        NameRef::from_bytes(&chunk.names[start as usize..(start + len) as usize])
    }

    pub fn kind(&self, slot: Slot) -> Kind {
        let (chunk, at) = self.at(slot);
        chunk.kind[at]
    }

    pub fn attrs(&self, slot: Slot) -> Attrs {
        let (chunk, at) = self.at(slot);
        chunk.attrs[at]
    }

    pub fn size(&self, slot: Slot) -> Option<u64> {
        let (chunk, at) = self.at(slot);
        (chunk.flags[at] & SIZE_KNOWN != 0).then(|| chunk.size[at])
    }

    pub fn modified(&self, slot: Slot) -> Time {
        let (chunk, at) = self.at(slot);
        chunk.modified[at]
    }

    pub fn created(&self, slot: Slot) -> Time {
        let (chunk, at) = self.at(slot);
        chunk.created[at]
    }

    pub fn id(&self, slot: Slot) -> Option<FileId> {
        let (chunk, at) = self.at(slot);
        chunk.id.get(at).copied().flatten()
    }

    pub fn file_type(&self, slot: Slot) -> u32 {
        let (chunk, at) = self.at(slot);
        chunk.file_type[at]
    }

    /// Whether the stored item says the same as `entry`, apart from the size of folders.
    pub fn same_as(&self, slot: Slot, entry: &Entry) -> bool {
        self.name(slot).as_bytes() == entry.name.as_bytes()
            && self.kind(slot) == entry.kind
            && self.attrs(slot) == entry.attrs
            && (size_flag(entry) == 0 || self.size(slot) == Some(entry.size))
            && self.modified(slot) == entry.modified
            && self.created(slot) == entry.created
            && (entry.id.is_none() || self.id(slot) == entry.id)
    }
}

/// Backends give folders a size of 0, which means "not counted". A folder with another size was counted.
fn size_flag(entry: &Entry) -> u8 {
    if entry.kind.is_container() && entry.size == 0 {
        0
    } else {
        SIZE_KNOWN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_do_not_see_later_changes() {
        let mut entries = Entries::default();
        for i in 0..CHUNK * 2 + 10 {
            entries.push(&Entry::file(format!("file {i}"), i as u64), 0);
        }
        let before = entries.clone();
        let slot = Slot(CHUNK as u32 + 3);
        let mut changed = Entry::file("new name", 7);
        changed.id = Some(FileId::new(9));
        entries.update(slot, &changed, 1);
        entries.remove(Slot(0));
        entries.push(&Entry::folder("later"), 0);

        assert_eq!(before.name(slot).display(), format!("file {}", CHUNK + 3));
        assert!(before.is_live(Slot(0)) && !entries.is_live(Slot(0)));
        assert_eq!(
            (
                entries.name(slot).display().as_ref(),
                entries.size(slot),
                entries.file_type(slot)
            ),
            ("new name", Some(7), 1)
        );
        assert_eq!(
            (entries.id(slot), entries.id(Slot(slot.0 + 1))),
            (Some(FileId::new(9)), None)
        );
        assert_eq!(before.slots() + 1, entries.slots());
        // The chunk nobody touched is still shared.
        assert!(!Arc::ptr_eq(&before.chunks[1], &entries.chunks[1]));
        let mut third = entries.clone();
        third.remove(Slot(0));
        assert!(Arc::ptr_eq(&third.chunks[1], &entries.chunks[1]));
    }

    #[test]
    fn folder_sizes() {
        let mut entries = Entries::default();
        let slot = entries.push(&Entry::folder("a"), 0).unwrap();
        assert_eq!(entries.size(slot), None);
        entries.set_folder_size(slot, Some(5));
        entries.update(slot, &Entry::folder("b"), 0);
        assert_eq!(
            entries.size(slot),
            Some(5),
            "a rename keeps what was counted"
        );
        assert!(entries.same_as(slot, &Entry::folder("b")));
        entries.set_folder_size(slot, None);
        assert_eq!(entries.size(slot), None);
    }
}
