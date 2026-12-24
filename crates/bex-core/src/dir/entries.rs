//! The items of one folder, one array per field, shared between the model and every snapshot.

use std::sync::Arc;

use crate::{
    entry::{Attrs, Entry, Extra, FileId, Kind, Time},
    name::NameRef,
};

/// The identity of an item for as long as its folder is open.
///
/// Slots are handed out in the order items arrive, counting from 0, and are never used again. Sorting, filtering and
/// renaming don't change them, so selection, focus and caches use slots and never row numbers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Slot(pub(super) u32);

impl Slot {
    /// The number, for a `Vec` with something extra per item, such as why a search found it.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

const CHUNK_BITS: u32 = 12;
const CHUNK: usize = 1 << CHUNK_BITS;

/// The chunk a slot is in, and its place there.
fn place(slot: Slot) -> (usize, usize) {
    (
        (slot.0 >> CHUNK_BITS) as usize,
        slot.0 as usize & (CHUNK - 1),
    )
}

/// Append-only columns in chunks of 4,096 items.
///
/// A snapshot holds the same chunks as the model. When the model changes a chunk that a snapshot still uses, it copies
/// that one chunk first (`Arc::make_mut`). Publishing therefore costs one pointer per 4,096 items, and a change in a
/// folder of any size copies a few hundred kilobytes at most.
///
/// Slots are never used again, so in a folder where files come and go all day the columns would grow without end. A
/// chunk in which nothing is left is therefore dropped: see [`tidy`](Self::tidy).
#[derive(Clone, Default)]
pub(super) struct Entries {
    /// `None`: everything that was in it has been removed.
    chunks: Vec<Option<Arc<Chunk>>>,
    len: u32,
    /// Chunks that lost items or names since the last `tidy`.
    untidy: Vec<u32>,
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
    /// Empty while no item of the chunk has any, which is the case everywhere but in S3.
    extra: Vec<Option<Arc<Extra>>>,
    /// Which folder an item is in, for search results. Empty for ordinary folders.
    folder: Vec<u32>,
    /// Items that have not been removed.
    live: u32,
    /// Bytes in `names` that belong to nobody any more.
    stale: u32,
}

const LIVE: u8 = 1;
const SIZE_KNOWN: u8 = 2;

impl Entries {
    /// Number of slots handed out so far, removed items included.
    pub fn slots(&self) -> u32 {
        self.len
    }

    /// The column data around a slot. Only for items that are live, or that were removed since the last `tidy`.
    fn at(&self, slot: Slot) -> (&Chunk, usize) {
        let (chunk, at) = place(slot);
        (self.chunks[chunk].as_ref().expect("a live item"), at)
    }

    fn at_mut(&mut self, slot: Slot) -> (&mut Chunk, usize) {
        let (chunk, at) = place(slot);
        let chunk = self.chunks[chunk].as_mut().expect("a live item");
        (Arc::make_mut(chunk), at)
    }

    /// Adds an item. `None` when all 4 billion slots are used.
    pub fn push(&mut self, entry: &Entry, file_type: u32, folder: u32) -> Option<Slot> {
        let slot = Slot(self.len);
        self.len = self.len.checked_add(1)?;
        if place(slot).1 == 0 {
            self.chunks.push(Some(Arc::default()));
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
        chunk.live += 1;
        if !chunk.id.is_empty() || entry.id.is_some() {
            chunk.id.resize(at, None);
            chunk.id.push(entry.id);
        }
        if !chunk.extra.is_empty() || entry.extra.is_some() {
            chunk.extra.resize(at, None);
            chunk.extra.push(entry.extra.clone());
        }
        if !chunk.folder.is_empty() || folder != 0 {
            chunk.folder.resize(at, 0);
            chunk.folder.push(folder);
        }
        if at + 1 == CHUNK {
            chunk.names.shrink_to_fit(); // it doubled on the way up, and grows no more
        }
        Some(slot)
    }

    /// Replaces everything about an item but its slot and its folder. A folder size that was counted earlier stays.
    pub fn update(&mut self, slot: Slot, entry: &Entry, file_type: u32) {
        let renamed = self.name(slot).as_bytes() != entry.name.as_bytes();
        let (chunk, at) = self.at_mut(slot);
        if renamed {
            chunk.stale += chunk.name_at[at].1;
            let start = chunk.names.len() as u32;
            chunk.names.extend_from_slice(entry.name.as_bytes());
            chunk.name_at[at] = (start, entry.name.as_bytes().len() as u32);
        }
        // What a file weighed says nothing about the folder that took its place.
        let same_kind = chunk.kind[at].is_container() == entry.kind.is_container();
        chunk.kind[at] = entry.kind;
        chunk.file_type[at] = file_type;
        chunk.attrs[at] = entry.attrs;
        if size_flag(entry) != 0 || !same_kind {
            chunk.size[at] = entry.size;
            chunk.flags[at] = chunk.flags[at] & !SIZE_KNOWN | size_flag(entry);
        }
        chunk.modified[at] = entry.modified;
        chunk.created[at] = entry.created;
        if entry.id.is_some() || !chunk.id.is_empty() {
            chunk.id.resize(chunk.kind.len(), None);
            chunk.id[at] = entry.id.or(chunk.id[at]);
        }
        if entry.extra.is_some() || !chunk.extra.is_empty() {
            chunk.extra.resize(chunk.kind.len(), None);
            chunk.extra[at] = entry.extra.clone();
        }
        if renamed {
            self.untidy(slot);
        }
    }

    pub fn set_folder_size(&mut self, slot: Slot, size: Option<u64>) {
        let (chunk, at) = self.at_mut(slot);
        chunk.size[at] = size.unwrap_or(0);
        chunk.flags[at] =
            chunk.flags[at] & !SIZE_KNOWN | if size.is_some() { SIZE_KNOWN } else { 0 };
    }

    /// Marks an item as gone. Its name can still be read until the next `tidy`.
    pub fn remove(&mut self, slot: Slot) {
        let (chunk, at) = self.at_mut(slot);
        if chunk.flags[at] & LIVE != 0 {
            chunk.flags[at] &= !LIVE;
            chunk.live -= 1;
            chunk.stale += chunk.name_at[at].1;
            self.untidy(slot);
        }
    }

    fn untidy(&mut self, slot: Slot) {
        let chunk = slot.0 >> CHUNK_BITS;
        if self.untidy.last() != Some(&chunk) {
            self.untidy.push(chunk);
        }
    }

    /// Gives back the memory of items and names that are gone. Nothing may ask about a removed item after this but
    /// [`is_live`](Self::is_live). `dropped` is told the first slot of every chunk that is empty now.
    pub fn tidy(&mut self, mut dropped: impl FnMut(Slot)) {
        for number in std::mem::take(&mut self.untidy) {
            let Some(shared) = &mut self.chunks[number as usize] else {
                continue;
            };
            if shared.live == 0 && shared.kind.len() == CHUNK {
                self.chunks[number as usize] = None;
                dropped(Slot(number << CHUNK_BITS));
            } else if shared.stale as usize > STALE.max(shared.names.len() / 3) {
                Arc::make_mut(shared).drop_stale_names();
            }
        }
    }

    /// Whether the chunk that starts with this slot was dropped, so that nothing is known about its items.
    pub fn is_dropped(&self, first: Slot) -> bool {
        self.chunks[place(first).0].is_none()
    }

    pub fn is_live(&self, slot: Slot) -> bool {
        let (chunk, at) = place(slot);
        let chunk = self.chunks.get(chunk).and_then(Option::as_ref);
        chunk
            .and_then(|chunk| chunk.flags.get(at))
            .is_some_and(|flags| flags & LIVE != 0)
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

    pub fn extra(&self, slot: Slot) -> Option<&Arc<Extra>> {
        let (chunk, at) = self.at(slot);
        chunk.extra.get(at).and_then(Option::as_ref)
    }

    /// The number of the folder the item is in. 0 in ordinary folders.
    pub fn folder(&self, slot: Slot) -> u32 {
        let (chunk, at) = self.at(slot);
        chunk.folder.get(at).copied().unwrap_or(0)
    }

    pub fn file_type(&self, slot: Slot) -> u32 {
        let (chunk, at) = self.at(slot);
        chunk.file_type[at]
    }

    /// The item as a backend would report it, with the size of a counted folder.
    pub fn entry(&self, slot: Slot) -> Entry {
        Entry {
            name: self.name(slot).to_name(),
            kind: self.kind(slot),
            size: self.size(slot).unwrap_or(0),
            allocated: None,
            modified: self.modified(slot),
            created: self.created(slot),
            attrs: self.attrs(slot),
            id: self.id(slot),
            extra: self.extra(slot).cloned(),
        }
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
            && self.extra(slot) == entry.extra.as_ref()
    }
}

/// Names that belong to nobody are kept until there is this much of them: writing a chunk anew costs a moment.
const STALE: usize = 16 * 1024;

impl Chunk {
    fn drop_stale_names(&mut self) {
        let mut names = Vec::with_capacity(self.names.len().saturating_sub(self.stale as usize));
        for ((start, len), flags) in self.name_at.iter_mut().zip(&self.flags) {
            let name = *start as usize..(*start + *len) as usize;
            *start = names.len() as u32;
            if flags & LIVE != 0 {
                names.extend_from_slice(&self.names[name]);
            } else {
                *len = 0;
            }
        }
        (self.names, self.stale) = (names, 0);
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

/// Bytes per slot that only the model needs: sort keys and names prepared for filtering. In the same chunks as
/// [`Entries`], and dropped with them.
#[derive(Default)]
pub(super) struct Arena(Vec<ArenaChunk>);

#[derive(Default)]
struct ArenaChunk {
    bytes: Vec<u8>,
    at: Vec<(u32, u32)>,
    /// Bytes that belong to nobody any more.
    stale: usize,
}

impl Arena {
    pub fn get(&self, slot: Slot) -> &[u8] {
        let (chunk, at) = place(slot);
        let chunk = &self.0[chunk];
        let (start, len) = chunk.at[at];
        &chunk.bytes[start as usize..(start + len) as usize]
    }

    /// Writes the bytes for a slot: the next new one, or one that has some already.
    pub fn set(&mut self, slot: Slot, write: impl FnOnce(&mut Vec<u8>)) {
        let (number, at) = place(slot);
        if number == self.0.len() {
            self.0.push(ArenaChunk::default());
        }
        let chunk = &mut self.0[number];
        let start = chunk.bytes.len();
        write(&mut chunk.bytes);
        let span = (start as u32, (chunk.bytes.len() - start) as u32);
        if at == chunk.at.len() {
            chunk.at.push(span);
            if at + 1 == CHUNK {
                chunk.bytes.shrink_to_fit();
            }
        } else {
            chunk.stale += chunk.at[at].1 as usize;
            chunk.at[at] = span;
            if chunk.stale > STALE.max(chunk.bytes.len() / 3) {
                chunk.drop_stale();
            }
        }
    }

    /// Forgets the chunk that starts with this slot.
    pub fn drop_chunk(&mut self, first: Slot) {
        self.0[place(first).0] = ArenaChunk::default();
    }

    /// Leaves out the chunk that comes next, because all its items are gone already.
    pub fn skip_chunk(&mut self) {
        self.0.push(ArenaChunk::default());
    }
}

impl ArenaChunk {
    fn drop_stale(&mut self) {
        let mut bytes = Vec::with_capacity(self.bytes.len() - self.stale);
        for (start, len) in &mut self.at {
            let from = *start as usize..(*start + *len) as usize;
            *start = bytes.len() as u32;
            bytes.extend_from_slice(&self.bytes[from]);
        }
        (self.bytes, self.stale) = (bytes, 0);
    }
}

/// How many slots share a chunk.
pub(super) const CHUNK_SLOTS: u32 = CHUNK as u32;

#[cfg(test)]
impl Entries {
    /// Chunks that hold memory, and bytes of names in them.
    pub fn held(&self) -> (usize, usize) {
        let chunks = self.chunks.iter().flatten();
        (chunks.clone().count(), chunks.map(|c| c.names.len()).sum())
    }
}

#[cfg(test)]
impl Arena {
    /// Bytes in use, stale ones included.
    pub fn held(&self) -> usize {
        self.0.iter().map(|c| c.bytes.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_do_not_see_later_changes() {
        let mut entries = Entries::default();
        for i in 0..CHUNK * 2 + 10 {
            entries.push(&Entry::file(format!("file {i}"), i as u64), 0, 0);
        }
        let before = entries.clone();
        let slot = Slot(CHUNK as u32 + 3);
        let mut changed = Entry::file("new name", 7);
        changed.id = Some(FileId::new(9));
        changed.extra = Some(Arc::default());
        entries.update(slot, &changed, 1);
        entries.remove(Slot(0));
        entries.push(&Entry::folder("later"), 0, 0);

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
        let next = Slot(slot.0 + 1);
        assert_eq!(
            (entries.id(slot), entries.id(next)),
            (Some(FileId::new(9)), None)
        );
        assert!(entries.extra(slot).is_some() && entries.extra(next).is_none());
        assert_eq!(entries.entry(slot), changed);
        assert_eq!(before.slots() + 1, entries.slots());
        // The chunk nobody touched is still shared.
        let shared = |a: &Entries, b: &Entries, chunk: usize| {
            let (a, b) = (a.chunks[chunk].as_ref(), b.chunks[chunk].as_ref());
            Arc::ptr_eq(a.unwrap(), b.unwrap())
        };
        assert!(!shared(&before, &entries, 1));
        let mut third = entries.clone();
        third.remove(Slot(0));
        assert!(shared(&third, &entries, 1));
    }

    #[test]
    fn folder_sizes() {
        let mut entries = Entries::default();
        let slot = entries.push(&Entry::folder("a"), 0, 0).unwrap();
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

    #[test]
    fn memory_of_removed_items_comes_back() {
        let mut entries = Entries::default();
        let mut arena = Arena::default();
        for i in 0..CHUNK * 3 {
            let name = format!("a file with quite a long name {i}");
            let slot = entries.push(&Entry::file(name.as_str(), 1), 0, 0).unwrap();
            arena.set(slot, |out| out.extend_from_slice(name.as_bytes()));
        }
        let earlier = entries.clone();
        let (all, bytes) = entries.held();
        // Everything in the second chunk goes, and every other item of the third.
        let (second, third) = (
            CHUNK as u32..CHUNK as u32 * 2,
            CHUNK as u32 * 2..CHUNK as u32 * 3,
        );
        second
            .chain(third.step_by(2))
            .for_each(|s| entries.remove(Slot(s)));
        entries.remove(Slot(CHUNK as u32)); // twice is once
        let mut dropped = Vec::new();
        entries.tidy(|slot| dropped.push(slot));
        dropped.iter().for_each(|&slot| arena.drop_chunk(slot));

        assert_eq!((all, dropped), (3, vec![Slot(CHUNK as u32)]));
        assert_eq!(entries.held().0, 2);
        assert!(entries.held().1 < bytes * 6 / 10, "{:?}", entries.held());
        assert!(!entries.is_live(Slot(CHUNK as u32 + 5)));
        let kept = Slot(CHUNK as u32 * 2 + 7);
        assert_eq!(entries.name(kept), earlier.name(kept));
        assert_eq!(arena.get(kept), entries.name(kept).as_bytes());
        assert!(
            earlier.is_live(Slot(CHUNK as u32 + 5)),
            "a snapshot keeps what it shows"
        );

        // One item that is renamed all day.
        for i in 0..50_000 {
            let name = format!("log {i}");
            entries.update(Slot(1), &Entry::file(name.as_str(), 1), 0);
            entries.tidy(|_| {});
            arena.set(Slot(1), |out| out.extend_from_slice(name.as_bytes()));
        }
        assert!(
            entries.held().1 < bytes && arena.held() < bytes,
            "{:?} {}",
            entries.held(),
            arena.held()
        );
        assert_eq!(arena.get(Slot(1)), b"log 49999");
        assert_eq!(entries.name(Slot(1)).display(), "log 49999");
    }
}
