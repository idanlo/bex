//! Files with several names: hard links.
//!
//! Windows' own folder is full of them. Most of `System32` is also in `WinSxS`, and counting every name would make a
//! fresh Windows look several gigabytes larger than it is.

use std::{cmp::Ordering, sync::Arc};

use bex_core::{
    entry::{Entry, FileId},
    location::Location,
};
use hashbrown::HashMap;

use super::{
    Flags, NodeId, Tree,
    build::seconds,
    columns::{Node, pack},
};
use crate::source::on_disk;

/// Key of a file, in two halves, and one of its items.
type Link = [u32; 3];

/// Names of files that have more than one. Twelve bytes each.
///
/// A name whose others were deleted stays, so that they are recognized when the deletion is undone. Files that had one
/// name all along are not here, so a hard link that is made to one of them after the scan counts as a file of its own
/// until everything is read again.
#[derive(Clone, Default)]
pub(super) struct Links {
    /// In order, and with everything decided. A drive with Windows on it has 70,000 of them, so what happens in one
    /// folder must not go through all.
    settled: Arc<Vec<Link>>,
    /// Those that were read since then, in this order. Something can be there twice, and what came last is right.
    noted: Vec<Link>,
    /// Items that were [noted](Flags::NOTED) and are gone since.
    gone: Vec<u32>,
}

impl Links {
    /// The links of a tree that was saved.
    pub fn new(mut links: Vec<Link>) -> Self {
        links.sort_unstable();
        Self {
            settled: Arc::new(links),
            ..Self::default()
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Link> {
        self.settled.iter().chain(&self.noted)
    }

    pub fn bytes(&self) -> usize {
        (self.settled.capacity() + self.noted.capacity()) * size_of::<Link>()
    }

    /// The same files under new numbers of their items.
    pub fn moved(&self, to: &HashMap<u32, u32>) -> Self {
        let moved = |links: &[Link]| {
            let moved = links.iter().filter_map(|[high, low, node]| {
                let node = to.get(node)?;
                Some([*high, *low, *node])
            });
            moved.collect::<Vec<_>>()
        };
        Self {
            settled: Arc::new(moved(&self.settled)),
            noted: moved(&self.noted),
            gone: Vec::new(),
        }
    }

    /// Whether anything was noted at all.
    fn is_empty(&self) -> bool {
        self.settled.is_empty() && self.noted.is_empty()
    }

    /// An item that has this file, or had it.
    fn find(&self, key: u64) -> Option<u32> {
        let names = self.settled.get(first_of(&self.settled, halves(key))..)?;
        let [high, low, node] = names.first()?;
        ([*high, *low] == halves(key)).then_some(*node)
    }
}

fn halves(key: u64) -> [u32; 2] {
    [(key >> 32) as u32, key as u32]
}

/// Where the names of a file begin.
fn first_of(links: &[Link], key: [u32; 2]) -> usize {
    links.partition_point(|link| link[..2] < key[..])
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
    /// How many were asked for so far.
    asked: usize,
    /// The files are in here of which the tree knew several names before.
    has_links: bool,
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
            asked: 0,
            has_links: false,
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
    /// The item that is known to have this file, if it is another one.
    fn other_name(&self, seen: &mut SeenFiles, key: u64, node: u32) -> Option<u32> {
        // For a few files it is quicker to look into the list for each. For many it pays to enter all that is in it.
        seen.asked += 1;
        if !seen.has_links && seen.asked > self.links.settled.len() / 32 {
            seen.has_links = true;
            for [high, low, node] in self.links.settled.iter() {
                seen.first(u64::from(*high) << 32 | u64::from(*low), *node);
            }
        }
        let first = seen.first(key, node);
        first
            .or_else(|| self.links.find(key).filter(|_| !seen.has_links))
            .filter(|first| *first != node)
    }

    /// Notes which file an item is. Returns whether that file is known under another name.
    pub(super) fn note_file(&mut self, seen: &mut SeenFiles, key: u64, node: u32) -> bool {
        if key == 0 {
            return false;
        }
        let first = self.other_name(seen, key, node);
        let flags = self.nodes.flags(node);
        if first.is_none() && !flags.contains(Flags::NOTED) {
            return false;
        }
        let [high, low] = halves(key);
        self.links.noted.push([high, low, node]);
        self.nodes.set_flags(node, flags | Flags::NOTED);
        if let Some(first) = first {
            let flags = self.nodes.flags(first);
            if !flags.contains(Flags::NOTED) {
                self.links.noted.push([high, low, first]);
                self.nodes.set_flags(first, flags | Flags::NOTED);
            }
        }
        first.is_some()
    }

    /// Remembers that an item is gone, with everything in it, so that files count under their other names from now on.
    pub(super) fn note_gone(&mut self, node: NodeId) {
        if self.links.is_empty() {
            return;
        }
        let mut gone = std::mem::take(&mut self.links.gone);
        let mut add = |node: NodeId| {
            if self.nodes.flags(node.0).contains(Flags::NOTED) {
                gone.push(node.0);
            }
        };
        add(node);
        self.for_each_below(node, add);
        self.links.gone = gone;
    }

    /// Decides under which of its names each file counts, and corrects the totals. Looks only at files of which a name
    /// was read or removed since the last time.
    ///
    /// While a scan runs, the first name that is found counts, and which one that is depends on the threads. In the
    /// end it is the one with the fewest folders above it, then the first by path. So two scans of the same disk give
    /// the same sizes, and `WinSxS` shows what it takes besides what `System32` uses.
    ///
    /// `ask` looks at a file itself. It is called when its names don't agree about its size.
    pub(crate) fn settle_links(&mut self, ask: &mut dyn FnMut(&Location) -> Option<Entry>) {
        if self.links.noted.is_empty() && self.links.gone.is_empty() {
            return;
        }
        let Links {
            settled,
            mut noted,
            gone,
        } = std::mem::take(&mut self.links);
        noted.reverse();
        noted.sort_by_key(|[_, _, node]| *node);
        noted.dedup_by_key(|[_, _, node]| *node);

        // An item that was read again may be another file now, so what is known of it goes as well.
        let mut old = gone;
        old.extend(noted.iter().map(|[_, _, node]| *node));
        old.sort_unstable();
        let mut files = Vec::new();
        let mut links = Vec::with_capacity(settled.len() + noted.len());
        for link in settled.iter() {
            if old.binary_search(&link[2]).is_ok() {
                files.push([link[0], link[1]]);
            } else {
                links.push(*link);
            }
        }
        noted.retain(|[_, _, node]| self.is_live(NodeId(*node)));
        noted.sort_unstable();
        files.extend(noted.iter().map(|[high, low, _]| [*high, *low]));
        files.sort_unstable();
        files.dedup();
        links.extend(noted);
        links.sort(); // the stable one, which is quick with two parts that are in order

        let mut end = 0;
        for key in files {
            // They are in the same order, and nearly every file is next to the last one when everything was read.
            if links.get(end).is_none_or(|next| next[..2] < key[..]) {
                end = first_of(&links, key);
            }
            let start = end;
            end += links[start..]
                .iter()
                .take_while(|link| link[..2] == key[..])
                .count();
            self.settle_file(&links[start..end], ask);
        }
        links.shrink_to_fit();
        self.links.settled = Arc::new(links);
    }

    /// The same for all files, as if they had just been found.
    #[cfg(test)]
    pub(crate) fn settle_all_links(&mut self) {
        let settled = std::mem::take(&mut self.links.settled);
        self.links.noted.splice(0..0, settled.iter().copied());
        self.settle_links(&mut |_| None);
    }

    /// Decides about one file.
    fn settle_file(&mut self, names: &[Link], ask: &mut dyn FnMut(&Location) -> Option<Entry>) {
        let better = |a: &&Link, b: &&Link| self.better_name(NodeId(a[2]), NodeId(b[2]));
        let Some(&[_, _, best]) = names.iter().min_by(better) else {
            return;
        };
        let facts = |node: Node| (node.size, node.disk, node.modified);
        let first = facts(self.nodes.get(best));
        if names
            .iter()
            .any(|link| facts(self.nodes.get(link[2])) != first)
        {
            // NTFS writes the size only into the folder with the name through which the file was changed.
            let asked = self.location(NodeId(best)).and_then(|at| ask(&at));
            let right = match asked {
                Some(entry) => (
                    entry.size,
                    pack(on_disk(&entry), entry.size),
                    seconds(entry.modified),
                ),
                // Whichever was brought up to date last.
                None => names
                    .iter()
                    .map(|link| facts(self.nodes.get(link[2])))
                    .max_by_key(|(size, disk, modified)| (*modified, *size, *disk))
                    .unwrap_or(first),
            };
            for [_, _, node] in names {
                self.change_file(*node, |file| {
                    (file.size, file.disk, file.modified) = right;
                });
            }
        }
        for [_, _, node] in names {
            self.change_file(*node, |file| {
                file.flags.set(Flags::ELSEWHERE, *node != best);
                file.flags.set(Flags::SHARED, names.len() > 1);
            });
        }
    }

    fn better_name(&self, a: NodeId, b: NodeId) -> Ordering {
        let depth = |node| self.ancestors(node).count();
        depth(a)
            .cmp(&depth(b))
            .then_with(|| self.compare_paths(a, b))
    }

    /// Changes what is known about a file, and the totals of the folders around it.
    fn change_file(&mut self, node: u32, change: impl FnOnce(&mut Node)) {
        let before = self.nodes.get(node);
        let mut after = before;
        change(&mut after);
        if after == before {
            return;
        }
        let usage = self.usage(NodeId(node));
        self.nodes.set(node, after);
        let difference = self.usage(NodeId(node)).minus(usage);
        self.add_above(after.inside, difference);
    }
}

#[cfg(test)]
mod tests {
    use bex_core::{
        entry::{Kind, Time},
        name::NameRef,
        testing::at,
    };

    use super::*;
    use crate::{
        category::Region,
        tree::{Listing, Reading},
    };

    fn file(name: &str, size: u64, changed: i64) -> Entry {
        Entry {
            size,
            allocated: Some(size.next_multiple_of(4096)),
            modified: Time::from_unix(changed, 0),
            id: Some(FileId::new(77)),
            ..Entry::new(NameRef::new(name).to_name(), Kind::File)
        }
    }

    /// `C:\top` and `C:\a\deep` are one file, and the folders say different things about it.
    fn two_names(top: Entry, deep: Entry) -> Tree {
        let mut tree = Tree::new(at(r"C:\"));
        let region = Region::of(tree.root());
        let mut reading = Reading::new(true);
        let mut enter = |tree: &mut Tree, folder, entries: Vec<Entry>| {
            let mut listing = Listing::default();
            for entry in entries {
                listing.push(&entry, region);
            }
            tree.apply(folder, &listing, &mut reading).unknown
        };
        let folder = Entry::new(NameRef::new("a").to_name(), Kind::Folder);
        let below = enter(&mut tree, 0, vec![top, folder]);
        enter(&mut tree, below[0], vec![deep]);
        tree
    }

    #[test]
    fn names_that_disagree() {
        // It grew through the deep name, and the folder of the other one says what it was before.
        let (top, deep) = (file("top", 0, 100), file("deep", 200_000, 500));
        let tree = two_names(top, deep.clone());

        let mut asked = Vec::new();
        let mut settled = tree.clone();
        settled.settle_links(&mut |at| {
            asked.push(at.to_string());
            Some(file("top", 300_000, 700)) // more was written since
        });
        assert_eq!(asked, [r"C:\top"]);
        let check = |tree: &Tree, size: u64, time: i64| {
            let total = tree.total();
            assert_eq!((total.size, total.files), (size, 2));
            assert_eq!(total.on_disk, size.next_multiple_of(4096));
            for (name, elsewhere) in [(r"C:\top", false), (r"C:\a\deep", true)] {
                let node = tree.find(&at(name)).unwrap();
                assert_eq!(tree.is_counted_elsewhere(node), elsewhere);
                assert_eq!((tree.size(node), tree.is_hard_link(node)), (size, true));
                assert_eq!(tree.modified(node), Time::from_unix(time, 0));
            }
        };
        check(&settled, 300_000, 700);
        settled.settle_links(&mut |_| panic!("nothing has changed"));
        settled.settle_all_links();
        check(&settled, 300_000, 700);

        // It can't be asked: the folder that was brought up to date last is right.
        let mut settled = tree;
        settled.settle_links(&mut |_| None);
        check(&settled, 200_000, 500);

        // Nobody is asked when they agree.
        let mut settled = two_names(file("top", 200_000, 500), deep);
        settled.settle_links(&mut |_| panic!("they agree"));
        check(&settled, 200_000, 500);
    }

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
