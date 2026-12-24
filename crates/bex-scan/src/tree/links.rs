//! Files with several names: hard links.
//!
//! Windows' own folder is full of them. Most of `System32` is also in `WinSxS`, and counting every name would make a
//! fresh Windows look several gigabytes larger than it is.

use std::{cmp::Ordering, sync::Arc};

use bex_core::entry::FileId;
use hashbrown::HashMap;

use super::{Flags, NodeId, Tree};

/// Names of files that have more than one: key of the file, item. Twelve bytes each.
///
/// A name whose others were deleted stays, so that they are recognized when the deletion is undone. Files that had one
/// name all along are not here, so a hard link that is made to one of them after the scan counts as a file of its own
/// until everything is read again.
#[derive(Clone, Default)]
pub(super) struct Links(Arc<Vec<[u32; 3]>>);

impl Links {
    pub fn new(links: Vec<[u32; 3]>) -> Self {
        Self(Arc::new(links))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &[u32; 3]> {
        self.0.iter()
    }

    pub fn bytes(&self) -> usize {
        self.0.capacity() * size_of::<[u32; 3]>()
    }

    /// The same files under new numbers of their items.
    pub fn moved(&self, to: &HashMap<u32, u32>) -> Self {
        let moved = self.0.iter().filter_map(|[high, low, node]| {
            let node = to.get(node)?;
            Some([*high, *low, *node])
        });
        Self(Arc::new(moved.collect()))
    }
}

/// A file's identity in 64 bits. 0 when there is none.
///
/// On NTFS this is the whole id. On ReFS it mixes the two halves; among ten million files, two different ones meet with
/// a chance of one in 400,000.
pub(crate) fn key(id: Option<FileId>) -> u64 {
    let id = id.map_or(0, FileId::get);
    let (high, low) = ((id >> 64) as u64, id as u64);
    low ^ high.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// The files that were seen, for telling when one comes up again under another name. Lives for one scan.
pub(crate) struct SeenFiles {
    /// On NTFS the lower 48 bits of an id are the number of a record in the file table. Those count up from 0 and are
    /// nearly all in use, so an array of them takes four bytes per file, where a hash map takes twenty.
    records: Option<Vec<Option<Box<[u32; PAGE]>>>>,
    others: HashMap<u64, u32>,
}

const PAGE: usize = 1024;
/// As many records as fit in 16 TB of file table. Anything above is not a record number.
const MOST_RECORDS: u64 = 1 << 34;
const EMPTY: u32 = u32::MAX;

impl SeenFiles {
    /// `are_records` when ids are those of a local NTFS disk. Servers make up ids of their own.
    pub fn new(are_records: bool) -> Self {
        Self {
            records: are_records.then(Vec::new),
            others: HashMap::new(),
        }
    }

    /// The item that has this file already. If there is none, `node` has it from now on.
    pub fn first(&mut self, key: u64, node: u32) -> Option<u32> {
        let record = key & 0xFFFF_FFFF_FFFF;
        let slot = match &mut self.records {
            Some(pages) if record < MOST_RECORDS => {
                let page = record as usize / PAGE;
                if page >= pages.len() {
                    pages.resize_with(page + 1, || None);
                }
                let page = pages[page].get_or_insert_with(|| Box::new([EMPTY; PAGE]));
                &mut page[record as usize % PAGE]
            }
            _ => self.others.entry(key).or_insert(EMPTY),
        };
        if *slot == EMPTY {
            *slot = node;
            return None;
        }
        Some(*slot)
    }
}

impl Tree {
    /// Enters the files with several names, so that a rescan of a part recognizes them.
    pub(super) fn known_links(&self, seen: &mut SeenFiles) {
        for [high, low, node] in self.links.0.iter() {
            seen.first(u64::from(*high) << 32 | u64::from(*low), *node);
        }
    }

    /// Notes which file an item is. Returns whether that file is known under another name.
    pub(super) fn note_file(&mut self, seen: &mut SeenFiles, key: u64, node: u32) -> bool {
        if key == 0 {
            return false;
        }
        let first = seen.first(key, node).filter(|first| *first != node);
        let flags = self.nodes.flags(node);
        if first.is_none() && !flags.contains(Flags::NOTED) {
            return false;
        }
        let links = Arc::make_mut(&mut self.links.0);
        let mut add = |node| links.push([(key >> 32) as u32, key as u32, node]);
        add(node);
        self.nodes.set_flags(node, flags | Flags::NOTED);
        if let Some(first) = first {
            let flags = self.nodes.flags(first);
            if !flags.contains(Flags::NOTED) {
                add(first);
                self.nodes.set_flags(first, flags | Flags::NOTED);
            }
        }
        first.is_some()
    }

    /// Decides under which of its names each file counts, and corrects the totals.
    ///
    /// While a scan runs, the first name that is found counts, and which one that is depends on the threads. In the
    /// end it is the one with the fewest folders above it, then the first by path. So two scans of the same disk give
    /// the same sizes, and `WinSxS` shows what it takes besides what `System32` uses.
    pub(crate) fn settle_links(&mut self) {
        let mut links = std::mem::take(Arc::make_mut(&mut self.links.0));
        // An item that was read again may be another file now. What was noted last is right.
        links.reverse();
        links.sort_by_key(|[_, _, node]| *node);
        links.dedup_by_key(|[_, _, node]| *node);
        links.retain(|[_, _, node]| self.is_live(NodeId(*node)));
        links.sort_unstable();
        for names in links.chunk_by(|a, b| a[..2] == b[..2]) {
            let better =
                |a: &&[u32; 3], b: &&[u32; 3]| self.better_name(NodeId(a[2]), NodeId(b[2]));
            let Some(&[_, _, best]) = names.iter().min_by(better) else {
                continue;
            };
            for [_, _, node] in names {
                self.count_file(*node, *node == best);
                let mut flags = self.nodes.flags(*node);
                flags.set(Flags::SHARED, names.len() > 1);
                self.nodes.set_flags(*node, flags);
            }
        }
        links.shrink_to_fit();
        self.links = Links(Arc::new(links));
    }

    fn better_name(&self, a: NodeId, b: NodeId) -> Ordering {
        let depth = |node| self.ancestors(node).count();
        depth(a)
            .cmp(&depth(b))
            .then_with(|| self.compare_paths(a, b))
    }

    /// Counts a file here, or no longer.
    fn count_file(&mut self, node: u32, here: bool) {
        let flags = self.nodes.flags(node);
        if flags.contains(Flags::ELSEWHERE) != here {
            return;
        }
        let before = self.usage(NodeId(node));
        self.nodes.set_flags(node, flags ^ Flags::ELSEWHERE);
        let change = self.usage(NodeId(node)).minus(before);
        self.add_above(self.nodes.inside(node), change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key(None), 0);
        assert_eq!(
            key(Some(FileId::new(0x0005_0000_0000_1234))),
            0x0005_0000_0000_1234
        );
        let refs = |folder: u128, file: u128| key(Some(FileId::new(folder << 64 | file)));
        assert_ne!(refs(1, 2), refs(2, 1));
        assert_ne!(refs(1, 2), refs(1, 3));
    }

    #[test]
    fn seen_before() {
        for are_records in [true, false] {
            let mut seen = SeenFiles::new(are_records);
            // The third is no record number.
            for (at, key) in [5, 5_000_000, 1 << 40].into_iter().enumerate() {
                assert_eq!(seen.first(key, at as u32), None);
                assert_eq!(seen.first(key, 77), Some(at as u32));
            }
        }
    }
}
