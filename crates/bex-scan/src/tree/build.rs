//! How a tree changes: listings come in, items are removed.

use std::hash::BuildHasher;

use bex_core::{
    entry::{Attrs, Entry, Time},
    name::NameRef,
};
use hashbrown::{DefaultHashBuilder, HashMap, HashTable};

use super::{
    Folder, FolderState, NodeId, Tree, Usage,
    columns::{Chunks, Flags, NONE, Node, pack},
    links::{self, SeenFiles},
};
use crate::{
    category::Region,
    source::{is_online_folder, on_disk},
};

/// The complete listing of one folder, as a scan thread hands it over: two allocations, however many items.
#[derive(Default)]
pub(crate) struct Listing {
    names: Vec<u8>,
    items: Vec<Item>,
}

/// One item of a [`Listing`].
#[derive(Clone, Copy)]
pub(crate) struct Item {
    /// Where its name ends. It starts where the one before ends.
    name_end: u32,
    flags: Flags,
    size: u64,
    disk: u32,
    modified: u32,
    /// Which file or folder it is: for telling hard links, and a folder from another one that was made in its place.
    /// 0: not known.
    file: u64,
    /// By this number the listing of this folder will come. [`NO_TICKET`] if none was asked for.
    pub ticket: u32,
}

/// What is kept of a folder's identity. 0 if there is none.
fn made(file: u64) -> u32 {
    (file ^ (file >> 32)) as u32
}

/// A time as the tree keeps it.
pub(super) fn seconds(time: Time) -> u32 {
    let seconds = time.unix_seconds();
    seconds.map_or(0, |s| s.clamp(0, u32::MAX.into()) as u32)
}

/// Not a number of a listing.
pub(crate) const NO_TICKET: u32 = u32::MAX;

impl Listing {
    /// Adds an item. The listing of a folder follows only if the caller gives it a ticket.
    pub fn push(&mut self, entry: &Entry, region: Region) -> &mut Item {
        self.names.extend_from_slice(entry.name.as_bytes());
        let attrs = [
            (Attrs::LINK, Flags::LINK),
            (Attrs::DEHYDRATED, Flags::ONLINE),
            (Attrs::HIDDEN, Flags::HIDDEN),
            (Attrs::SYSTEM, Flags::SYSTEM),
        ];
        let mut flags = Flags::empty();
        for (attr, flag) in attrs {
            flags.set(flag, entry.attrs.contains(attr));
        }
        let folder = entry.kind.is_container();
        if folder {
            flags.set(Flags::ONLINE, is_online_folder(entry));
        }
        flags.set(Flags::FOLDER, folder && !entry.attrs.is_link());
        // A link to a folder, of either sort, is shown as a folder and is a dead end.
        flags.set(Flags::JUNCTION, folder && entry.attrs.is_link());
        let link = entry.attrs.is_link();
        let size = if folder || link { 0 } else { entry.size };
        let on_disk = if folder || link { 0 } else { on_disk(entry) };
        self.items.push(Item {
            name_end: self.names.len() as u32,
            flags: if folder {
                flags
            } else {
                flags.with_category(region.category(&entry.name))
            },
            size,
            disk: pack(on_disk, size),
            modified: seconds(entry.modified),
            file: if link { 0 } else { links::key(entry.id) },
            ticket: NO_TICKET,
        });
        let last = self.items.len() - 1;
        &mut self.items[last]
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    fn iter(&self) -> impl Iterator<Item = (&[u8], &Item)> {
        let mut start = 0;
        self.items.iter().map(move |item| {
            let end = item.name_end as usize;
            (&self.names[std::mem::replace(&mut start, end)..end], item)
        })
    }
}

/// What a scan needs besides the tree, and what is thrown away when it ends.
pub(crate) struct Reading {
    names: Interner,
    seen: SeenFiles,
}

/// Finds names that are in the tree already. `index.js` and `__init__.py` are there thousands of times.
#[derive(Default)]
pub(super) struct Interner {
    table: HashTable<(u32, u16)>,
    hasher: DefaultHashBuilder,
}

impl Reading {
    /// `ids_are_records`: see [`SeenFiles::new`].
    pub fn new(ids_are_records: bool) -> Self {
        Self {
            names: Interner::default(),
            seen: SeenFiles::new(ids_are_records),
        }
    }
}

impl Interner {
    /// Where the name is. `None` if the tree is full: 4 GB of names.
    pub fn add(&mut self, names: &mut Chunks<u8, 16>, name: &[u8]) -> Option<(u32, u16)> {
        let len = u16::try_from(name.len()).ok()?;
        let hash = self.hasher.hash_one(name);
        let same = |(at, len): &(u32, u16)| names.slice(*at, usize::from(*len)) == name;
        if let Some(known) = self.table.find(hash, same) {
            return Some(*known);
        }
        let new = (names.push(name)?, len);
        let rehash =
            |(at, len): &(u32, u16)| self.hasher.hash_one(names.slice(*at, usize::from(*len)));
        self.table.insert_unique(hash, new, rehash);
        Some(new)
    }
}

/// What a listing led to.
#[derive(Default)]
pub(crate) struct Applied {
    /// Folders whose listing was announced: ticket, number of the folder.
    pub announced: Vec<(u32, u32)>,
    /// Folders that nobody has listed so far and whose listing was not announced.
    pub unknown: Vec<u32>,
}

impl Tree {
    pub(super) fn add_root(&mut self, title: &[u8], region: Region) {
        let name_at = self.names.push(title);
        let folder = self.folders.push(&[Folder {
            node: NodeId::ROOT.0,
            inside: NONE,
            region,
            ..Folder::default()
        }]);
        debug_assert_eq!(folder, Some(0));
        self.folder_count = 1;
        self.nodes.push(Node {
            inside: NONE,
            name_at: name_at.unwrap_or(0),
            name_len: name_at.map_or(0, |_| title.len() as u16),
            flags: Flags::FOLDER,
            size: 0,
            disk: 0,
            modified: 0,
        });
    }

    /// The number of a folder, by which its listing is entered.
    pub(crate) fn folder_number(&self, node: NodeId) -> Option<u32> {
        self.is_folder(node).then(|| self.nodes.disk(node.0))
    }

    pub(crate) fn folder_node(&self, folder: u32) -> NodeId {
        NodeId(self.folders.get(folder).node)
    }

    pub(crate) fn region(&self, folder: u32) -> Region {
        self.folders.get(folder).region
    }

    pub(crate) fn set_state(&mut self, folder: u32, state: FolderState) {
        if self.folders.get(folder).state != state {
            self.folders.get_mut(folder).state = state;
        }
    }

    /// Enters what a folder contains now, whether it was known before or not, and corrects all totals.
    ///
    /// If the folder has the same items as before, they are updated and keep their numbers. Otherwise all of them get
    /// new ones, and folders that are still there take what is in them along. Folders that weren't there before start
    /// empty.
    pub(crate) fn apply(
        &mut self,
        folder: u32,
        listing: &Listing,
        reading: &mut Reading,
    ) -> Applied {
        let mut applied = Applied::default();
        let Folder { first, count, .. } = *self.folders.get(folder);
        let same = count as usize == listing.len()
            && (first..).zip(listing.iter()).all(|(id, (name, item))| {
                let (flags, (at, len)) = (self.nodes.flags(id), self.nodes.name(id));
                !flags.contains(Flags::DEAD)
                    && flags.contains(Flags::FOLDER) == item.flags.contains(Flags::FOLDER)
                    && (!flags.contains(Flags::FOLDER)
                        || self.is_same_folder(self.nodes.disk(id), item))
                    && self.names.slice(at, len) == name
            });
        if same {
            for (id, (_, item)) in (first..).zip(listing.iter()) {
                self.update(id, item, reading);
                if item.flags.contains(Flags::FOLDER) {
                    self.announce(self.nodes.disk(id), item, false, &mut applied);
                }
            }
        } else {
            self.replace(folder, listing, reading, &mut applied);
        }
        let now = self.count_folder(folder);
        let change = now.minus(self.folders.get(folder).usage);
        self.add_above(folder, change);
        applied
    }

    fn announce(&mut self, folder: u32, item: &Item, new: bool, applied: &mut Applied) {
        if item.flags.contains(Flags::ONLINE) {
            self.set_state(folder, FolderState::Online);
        } else if item.ticket != NO_TICKET {
            applied.announced.push((item.ticket, folder));
        } else if new || self.folders.get(folder).state == FolderState::Online {
            applied.unknown.push(folder);
        }
    }

    /// A known item, read again.
    fn update(&mut self, id: u32, item: &Item, reading: &mut Reading) {
        const KEPT: Flags = Flags::SHARED.union(Flags::ELSEWHERE).union(Flags::NOTED);
        let before = self.nodes.get(id);
        let folder = item.flags.contains(Flags::FOLDER);
        let now = Node {
            flags: item.flags | (before.flags & KEPT),
            size: item.size,
            disk: if folder { before.disk } else { item.disk },
            modified: item.modified,
            ..before
        };
        let same = (now.flags, now.size, now.disk, now.modified)
            == (before.flags, before.size, before.disk, before.modified);
        if !same {
            self.nodes.set(id, now); // not otherwise: a rescan that finds nothing new copies nothing
        }
        if !folder {
            self.note_file(&mut reading.seen, item.file, id);
        } else if self.folders.get(before.disk).made != made(item.file) {
            self.folders.get_mut(before.disk).made = made(item.file);
        }
    }

    /// Whether a folder is the one that had this name before. A build can delete a folder and make it again between two
    /// looks, and then nothing that is known of the old one is true of the new one.
    fn is_same_folder(&self, folder: u32, item: &Item) -> bool {
        let (before, now) = (self.folders.get(folder).made, made(item.file));
        before == now || before == 0 || now == 0
    }

    fn replace(
        &mut self,
        folder: u32,
        listing: &Listing,
        reading: &mut Reading,
        applied: &mut Applied,
    ) {
        let Folder {
            first,
            count,
            region,
            ..
        } = *self.folders.get(folder);
        let mut known = HashMap::new();
        for id in first..first + count {
            let flags = self.nodes.flags(id);
            if flags.contains(Flags::DEAD) {
                continue;
            }
            if flags.contains(Flags::FOLDER) {
                let (at, len) = self.nodes.name(id);
                known.insert(self.names.slice(at, len).to_vec(), self.nodes.disk(id));
            } else {
                self.note_gone(NodeId(id));
            }
            self.nodes.set_flags(id, flags | Flags::DEAD);
        }
        self.dead += count;

        let start = self.nodes.len();
        for (name, item) in listing.iter() {
            let Some((name_at, name_len)) = reading.names.add(&mut self.names, name) else {
                continue;
            };
            let mut node = Node {
                inside: folder,
                name_at,
                name_len,
                flags: item.flags,
                size: item.size,
                disk: item.disk,
                modified: item.modified,
            };
            if !item.flags.contains(Flags::FOLDER) {
                if let Some(id) = self.nodes.push(node)
                    && self.note_file(&mut reading.seen, item.file, id)
                {
                    // Counted where it was first found, until `settle_links` decides.
                    let flags = self.nodes.flags(id);
                    self.nodes.set_flags(id, flags | Flags::ELSEWHERE);
                }
                continue;
            }
            let mut old = known.remove(name);
            if let Some(gone) = old.filter(|old| !self.is_same_folder(*old, item)) {
                self.lose_folder(gone);
                old = None;
            }
            let number = old.or_else(|| {
                let region = region.below(NameRef::from_wtf8(name)?);
                let new = Folder {
                    inside: folder,
                    region,
                    ..Folder::default()
                };
                let number = self.folders.push(&[new])?;
                self.folder_count += 1;
                Some(number)
            });
            let Some(number) = number else { continue };
            node.disk = number;
            if let Some(id) = self.nodes.push(node) {
                let folder = self.folders.get_mut(number);
                (folder.node, folder.made) = (id, made(item.file));
                self.announce(number, item, old.is_none(), applied);
            }
        }
        let end = self.nodes.len();
        for gone in known.into_values() {
            self.lose_folder(gone);
        }
        let folder = self.folders.get_mut(folder);
        (folder.first, folder.count) = (start, end - start);
    }

    /// What is in this folder is gone with it.
    fn lose_folder(&mut self, folder: u32) {
        let Folder { node, usage, .. } = *self.folders.get(folder);
        self.dead += usage.files + usage.folders;
        self.note_gone(NodeId(node));
    }

    /// Adds up what is directly in a folder and what its folders say they have.
    pub(super) fn count_folder(&self, folder: u32) -> Usage {
        let folder = self.folders.get(folder);
        (folder.first..folder.first + folder.count)
            .filter(|id| !self.nodes.flags(*id).contains(Flags::DEAD))
            .fold(Usage::default(), |sum, id| {
                sum.plus(self.with_itself(NodeId(id)))
            })
    }

    /// Of an item and everything in it: what its folder's total goes down by if it disappears.
    fn with_itself(&self, node: NodeId) -> Usage {
        let usage = self.usage(node);
        Usage {
            folders: usage.folders + u32::from(self.is_folder(node)),
            ..usage
        }
    }

    /// Adds to a folder and all folders around it.
    pub(super) fn add_above(&mut self, folder: u32, change: Usage) {
        if change == Usage::default() {
            return;
        }
        let mut at = folder;
        while at != NONE {
            let folder = self.folders.get_mut(at);
            folder.usage = folder.usage.plus(change);
            at = folder.inside;
        }
    }

    /// Takes an item out, with everything in it. If a file in it has a name elsewhere, it counts there from now on:
    /// deleting one name of two frees nothing.
    pub(crate) fn remove(&mut self, node: NodeId) -> bool {
        if node == NodeId::ROOT || !self.is_live(node) {
            return false;
        }
        let gone = self.with_itself(node);
        self.dead += gone.files + gone.folders;
        self.note_gone(node);
        let flags = self.nodes.flags(node.0);
        self.nodes.set_flags(node.0, flags | Flags::DEAD);
        self.add_above(self.nodes.inside(node.0), Usage::default().minus(gone));
        true
    }

    /// Whether so much of the tree is gone that it should be made anew.
    pub(crate) fn is_worn(&self) -> bool {
        self.dead > 10_000 && self.dead > self.nodes.len() / 4
    }

    /// The same tree without what is gone. Items get new numbers.
    pub(crate) fn compacted(&self) -> Tree {
        let mut new = Tree {
            generation: self.generation + 1,
            ..Tree::blank(self.root.clone())
        };
        let mut names = Interner::default();
        let mut moved = HashMap::new(); // only items that links refer to
        new.add_root(
            self.name(NodeId::ROOT).as_bytes(),
            self.folders.get(0).region,
        );
        let mut open = vec![(0, 0)];
        while let Some((from, to)) = open.pop() {
            let old = *self.folders.get(from);
            let first = new.nodes.len();
            for id in old.first..old.first + old.count {
                let mut node = self.nodes.get(id);
                if node.flags.contains(Flags::DEAD) {
                    continue;
                }
                let (at, len) = self.nodes.name(id);
                let Some((at, len)) = names.add(&mut new.names, self.names.slice(at, len)) else {
                    continue;
                };
                (node.name_at, node.name_len, node.inside) = (at, len, to);
                if node.flags.contains(Flags::FOLDER) {
                    let from = node.disk;
                    let folder = Folder {
                        node: new.nodes.len(),
                        inside: to,
                        ..*self.folders.get(from)
                    };
                    let Some(number) = new.folders.push(&[folder]) else {
                        continue;
                    };
                    new.folder_count += 1;
                    node.disk = number;
                    open.push((from, number));
                }
                if let Some(to) = new.nodes.push(node)
                    && node.flags.contains(Flags::NOTED)
                {
                    moved.insert(id, to);
                }
            }
            let folder = new.folders.get_mut(to);
            (folder.first, folder.count) = (first, new.nodes.len() - first);
            (folder.usage, folder.state) = (old.usage, old.state);
        }
        new.links = self.links.moved(&moved);
        new
    }
}
