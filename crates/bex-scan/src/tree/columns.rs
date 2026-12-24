//! Where the items of a tree are kept: one array per field, in chunks that snapshots share.

use std::sync::Arc;

use bitflags::bitflags;

use crate::category::Category;

/// "No such number".
pub(crate) const NONE: u32 = u32::MAX;

/// Values in chunks of `1 << BITS`, which are never moved.
///
/// A `Vec` that grows needs three times its size for a moment. This one grows by a chunk. A clone shares the chunks,
/// and whoever then changes one copies that one first, so a snapshot of a million items costs microseconds.
pub(crate) struct Chunks<T, const BITS: u32> {
    chunks: Vec<Arc<Vec<T>>>,
}

impl<T, const BITS: u32> Default for Chunks<T, BITS> {
    fn default() -> Self {
        Self { chunks: Vec::new() }
    }
}

impl<T, const BITS: u32> Clone for Chunks<T, BITS> {
    fn clone(&self) -> Self {
        Self {
            chunks: self.chunks.clone(),
        }
    }
}

impl<T: Copy, const BITS: u32> Chunks<T, BITS> {
    const SIZE: usize = 1 << BITS;

    pub fn get(&self, at: u32) -> &T {
        &self.chunks[(at >> BITS) as usize][at as usize & (Self::SIZE - 1)]
    }

    /// `len` values from `at` on. They must have been added together.
    pub fn slice(&self, at: u32, len: usize) -> &[T] {
        let start = at as usize & (Self::SIZE - 1);
        self.chunks
            .get((at >> BITS) as usize)
            .and_then(|chunk| chunk.get(start..start + len))
            .unwrap_or_default()
    }

    pub fn get_mut(&mut self, at: u32) -> &mut T {
        &mut Self::own(&mut self.chunks[(at >> BITS) as usize])[at as usize & (Self::SIZE - 1)]
    }

    fn own(chunk: &mut Arc<Vec<T>>) -> &mut Vec<T> {
        if Arc::get_mut(chunk).is_none() {
            let mut copy = Vec::with_capacity(Self::SIZE); // `make_mut` would leave no room to grow
            copy.extend_from_slice(chunk);
            *chunk = Arc::new(copy);
        }
        Arc::make_mut(chunk)
    }

    /// Adds values next to each other and returns the number of the first. `None` when all numbers are used, or if
    /// they are too many for a chunk.
    pub fn push(&mut self, values: &[T]) -> Option<u32> {
        if self
            .chunks
            .last()
            .is_none_or(|last| last.len() + values.len() > Self::SIZE)
        {
            let full = self.chunks.len() == 1 << (u32::BITS - BITS);
            if full || values.len() > Self::SIZE {
                return None;
            }
            self.chunks.push(Arc::new(Vec::with_capacity(Self::SIZE)));
        }
        let index = self.chunks.len() - 1;
        let chunk = Self::own(&mut self.chunks[index]);
        let at = chunk.len();
        chunk.extend_from_slice(values);
        Some((index as u32) << BITS | at as u32)
    }

    pub fn bytes(&self) -> usize {
        self.chunks.len() * (Self::SIZE * size_of::<T>() + size_of::<Arc<Vec<T>>>())
    }
}

bitflags! {
    /// What is known about an item. The upper bits hold the number of its category.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub(crate) struct Flags: u16 {
        /// Has an entry in the list of folders. Links to folders don't.
        const FOLDER = 1;
        const LINK = 1 << 1;
        const JUNCTION = 1 << 2;
        /// The content is not on this disk.
        const ONLINE = 1 << 3;
        const HIDDEN = 1 << 4;
        const SYSTEM = 1 << 5;
        /// Gone, or replaced by a newer listing of its folder.
        const DEAD = 1 << 6;
        /// The file has other names in this tree.
        const SHARED = 1 << 7;
        /// The file is counted under one of its other names.
        const ELSEWHERE = 1 << 8;

        const CATEGORY = 0b111 << 9;
        /// It is in the tree's list of files that have, or had, several names.
        const NOTED = 1 << 12;
    }
}

const CATEGORY_SHIFT: u32 = 9;

impl Flags {
    pub fn with_category(self, category: Category) -> Self {
        self.difference(Self::CATEGORY)
            | Self::from_bits_retain((category as u16) << CATEGORY_SHIFT)
    }

    pub fn category(self) -> Category {
        Category::from_index((self & Self::CATEGORY).bits() >> CATEGORY_SHIFT)
    }
}

/// Everything about an item but its name: 28 bytes. The name takes about 14 more on real disks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    /// Number of the folder it is in, among the folders. [`NONE`] for the top.
    pub inside: u32,
    pub name_at: u32,
    pub name_len: u16,
    pub flags: Flags,
    pub size: u64,
    /// Bytes on disk, see [`pack`]. For a folder its number among the folders.
    pub disk: u32,
    /// Seconds since 1970. 0: not known.
    pub modified: u32,
}

const NODE_BITS: u32 = 12;
const NODE_CHUNK: usize = 1 << NODE_BITS;

/// The items, as one array per field: `Node` as a structure would take 32 bytes.
#[derive(Clone, Default)]
pub(crate) struct Nodes {
    chunks: Vec<Arc<NodeChunk>>,
    len: u32,
}

#[derive(Clone)]
struct NodeChunk {
    size: [u64; NODE_CHUNK],
    inside: [u32; NODE_CHUNK],
    name_at: [u32; NODE_CHUNK],
    disk: [u32; NODE_CHUNK],
    modified: [u32; NODE_CHUNK],
    name_len: [u16; NODE_CHUNK],
    flags: [Flags; NODE_CHUNK],
}

impl Nodes {
    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn bytes(&self) -> usize {
        self.chunks.len() * size_of::<NodeChunk>()
    }

    /// `None` when all numbers are used.
    pub fn push(&mut self, node: Node) -> Option<u32> {
        let id = self.len;
        if id == NONE {
            return None;
        }
        if id as usize & (NODE_CHUNK - 1) == 0 {
            self.chunks.push(Arc::new(NodeChunk {
                size: [0; NODE_CHUNK],
                inside: [0; NODE_CHUNK],
                name_at: [0; NODE_CHUNK],
                disk: [0; NODE_CHUNK],
                modified: [0; NODE_CHUNK],
                name_len: [0; NODE_CHUNK],
                flags: [Flags::empty(); NODE_CHUNK],
            }));
        }
        self.len += 1;
        self.set(id, node);
        Some(id)
    }

    pub fn set(&mut self, id: u32, node: Node) {
        let (chunk, at) = self.at_mut(id);
        chunk.size[at] = node.size;
        chunk.inside[at] = node.inside;
        chunk.name_at[at] = node.name_at;
        chunk.disk[at] = node.disk;
        chunk.modified[at] = node.modified;
        chunk.name_len[at] = node.name_len;
        chunk.flags[at] = node.flags;
    }

    pub fn get(&self, id: u32) -> Node {
        let (chunk, at) = self.at(id);
        Node {
            inside: chunk.inside[at],
            name_at: chunk.name_at[at],
            name_len: chunk.name_len[at],
            flags: chunk.flags[at],
            size: chunk.size[at],
            disk: chunk.disk[at],
            modified: chunk.modified[at],
        }
    }

    fn at(&self, id: u32) -> (&NodeChunk, usize) {
        (
            &self.chunks[(id >> NODE_BITS) as usize],
            id as usize & (NODE_CHUNK - 1),
        )
    }

    fn at_mut(&mut self, id: u32) -> (&mut NodeChunk, usize) {
        (
            Arc::make_mut(&mut self.chunks[(id >> NODE_BITS) as usize]),
            id as usize & (NODE_CHUNK - 1),
        )
    }

    pub fn inside(&self, id: u32) -> u32 {
        let (chunk, at) = self.at(id);
        chunk.inside[at]
    }

    pub fn name(&self, id: u32) -> (u32, usize) {
        let (chunk, at) = self.at(id);
        (chunk.name_at[at], chunk.name_len[at].into())
    }

    pub fn flags(&self, id: u32) -> Flags {
        let (chunk, at) = self.at(id);
        chunk.flags[at]
    }

    pub fn set_flags(&mut self, id: u32, flags: Flags) {
        if self.flags(id) != flags {
            let (chunk, at) = self.at_mut(id);
            chunk.flags[at] = flags;
        }
    }

    pub fn size(&self, id: u32) -> u64 {
        let (chunk, at) = self.at(id);
        chunk.size[at]
    }

    pub fn disk(&self, id: u32) -> u32 {
        let (chunk, at) = self.at(id);
        chunk.disk[at]
    }

    pub fn modified(&self, id: u32) -> u32 {
        let (chunk, at) = self.at(id);
        chunk.modified[at]
    }
}

/// "As much as its size": files of some bytes that a disk has inline, and everything in S3.
const AS_SIZE: u32 = u32::MAX;

/// Two bits choose the unit, thirty count. NTFS gives out multiples of 8 bytes for tiny files and of the cluster size,
/// 4 KB nearly everywhere, for others: both are exact here, up to 1 GB and 4 TB. Beyond that it is rounded up.
const UNITS: [u32; 4] = [0, 12, 16, 24];
const COUNT_BITS: u32 = 30;

/// Bytes on disk in 32 bits.
pub(crate) fn pack(on_disk: u64, size: u64) -> u32 {
    const MOST: u64 = (1 << COUNT_BITS) - 1;
    if on_disk == size {
        return AS_SIZE;
    }
    UNITS
        .iter()
        .zip(0u32..)
        .map(|(shift, unit)| (unit, on_disk.div_ceil(1 << shift)))
        .find(|(_, count)| *count < MOST)
        .map_or(AS_SIZE - 1, |(unit, count)| {
            unit << COUNT_BITS | count as u32
        })
}

/// The inverse of [`pack`].
pub(crate) fn unpack(packed: u32, size: u64) -> u64 {
    if packed == AS_SIZE {
        return size;
    }
    let count = u64::from(packed & ((1 << COUNT_BITS) - 1));
    count << UNITS[(packed >> COUNT_BITS) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_node_takes_28_bytes() {
        assert_eq!(size_of::<NodeChunk>(), 28 * NODE_CHUNK);
    }

    #[test]
    fn chunks_grow_and_share() {
        let mut names = Chunks::<u8, 4>::default();
        assert_eq!(names.push(b"0123456789"), Some(0));
        assert_eq!(names.push(b"abcdef"), Some(10));
        let before = names.clone();
        // Doesn't fit in what is left of a chunk, and never in one.
        assert_eq!(names.push(b"xyz"), Some(16));
        assert_eq!(names.push(&[0; 17]), None);
        *names.get_mut(0) = b'!';
        assert_eq!(
            (names.slice(0, 3), before.slice(0, 3)),
            (&b"!12"[..], &b"012"[..])
        );
        assert_eq!(names.slice(16, 3), b"xyz");
        assert_eq!(names.slice(99, 3), b"");
    }

    #[test]
    fn categories_in_flags() {
        for category in Category::ALL {
            let flags = (Flags::HIDDEN | Flags::ELSEWHERE).with_category(category);
            assert_eq!(flags.category(), category);
            assert!(flags.contains(Flags::HIDDEN | Flags::ELSEWHERE));
            assert!(!flags.contains(Flags::DEAD));
        }
    }

    #[test]
    fn exact_where_disks_are() {
        for bytes in [0, 8, 696, 4096, 12_288, 1 << 30, 5 << 30, 3 << 40] {
            assert_eq!(unpack(pack(bytes, 1), 1), bytes);
        }
        assert_eq!(
            unpack(pack(12_345_678_901, 12_345_678_901), 12_345_678_901),
            12_345_678_901
        );
        // Bogus numbers from a broken disk end up large and don't overflow anything.
        assert!(unpack(pack(u64::MAX, 1), 1) > 1 << 53);
    }

    proptest! {
        #[test]
        fn never_too_little(bytes in 0u64..1 << 50, shift in 0u32..40) {
            let bytes = bytes >> shift;
            let back = unpack(pack(bytes, 1), 1);
            prop_assert!(back >= bytes);
            prop_assert!(back - bytes <= bytes / 10_000, "{bytes} became {back}");
        }
    }
}
