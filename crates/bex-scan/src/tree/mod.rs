//! The size tree: every file and folder below the place that was scanned, with what it takes.
//!
//! About 45 bytes per item: 28 for the fields, 14 for the name, and 48 for each folder. The items of a folder are next
//! to each other, because its listing is added at once, so a folder needs no list of what is in it.
//!
//! A [`Tree`] is a value. Cloning one costs microseconds, since clones share everything that is the same. The scan
//! changes its own and publishes clones of it, and whoever has one can read it for as long as they like.

mod build;
mod columns;
mod links;
mod query;
mod save;

use std::{borrow::Cow, cmp::Ordering, sync::Arc};

use bex_core::{
    entry::{Attrs, Kind, Time},
    error::ErrorKind,
    location::Location,
    name::{Name, NameRef},
};
use hashbrown::HashMap;

pub(crate) use build::{Listing, NO_TICKET, Reading};
use columns::{Chunks, Flags, NONE, Nodes, unpack};
pub use query::SizeBy;

use crate::category::{Category, Region};

/// One item of a [`Tree`].
///
/// Numbers stay the same from one tree of a scan to the next, for items that are still there, until
/// [`Tree::generation`] changes. An item that is gone is not [live](Tree::is_live) any more. To keep hold of an item for
/// longer, keep its [`location`](Tree::location).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    /// The place that was scanned.
    pub const ROOT: NodeId = NodeId(0);

    /// The number, for ids of elements.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// What something takes, with everything below it.
///
/// A file with several names (hard links) is counted once, under one of them: the one nearest to the top, and among
/// equals the first by name. The other names count as files with nothing in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Bytes in the files.
    pub size: u64,
    /// Bytes on the disk. Less than `size` for sparse and compressed files and for those that are only in the cloud,
    /// a little more for others.
    pub on_disk: u64,
    /// Files, links to files included.
    pub files: u32,
    /// Folders. Links to folders are not entered and not counted.
    pub folders: u32,
}

impl Usage {
    pub(crate) fn plus(self, other: Usage) -> Usage {
        // Wrapping, because `minus` is used to make differences, which can be negative.
        Usage {
            size: self.size.wrapping_add(other.size),
            on_disk: self.on_disk.wrapping_add(other.on_disk),
            files: self.files.wrapping_add(other.files),
            folders: self.folders.wrapping_add(other.folders),
        }
    }

    fn minus(self, other: Usage) -> Usage {
        Usage {
            size: self.size.wrapping_sub(other.size),
            on_disk: self.on_disk.wrapping_sub(other.on_disk),
            files: self.files.wrapping_sub(other.files),
            folders: self.folders.wrapping_sub(other.folders),
        }
    }
}

/// Whether a folder has been read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderState {
    /// Not yet, or not completely, because the scan was stopped.
    #[default]
    Waiting,
    /// Yes.
    Read,
    /// It can't be. What was there when it was tried last, if anything, is counted.
    Unreadable(ErrorKind),
    /// Only in the cloud. Reading it would ask the provider for it, so it is left alone. It takes no room here.
    Online,
}

#[derive(Clone, Copy, Debug, Default)]
struct Folder {
    /// Its item.
    node: u32,
    /// The folder it is in, or [`NONE`].
    inside: u32,
    /// Its items: `count` of them from `first` on.
    first: u32,
    count: u32,
    /// Which folder it is, to notice when it is replaced by another one with its name. 0: not known.
    made: u32,
    /// Of everything in it, without itself.
    usage: Usage,
    state: FolderState,
    region: Region,
}

const _: () = assert!(size_of::<Folder>() == 48);

/// The size tree of one place. See the [module](self).
#[derive(Clone)]
pub struct Tree {
    root: Arc<Location>,
    nodes: Nodes,
    folders: Chunks<Folder, 10>,
    folder_count: u32,
    names: Chunks<u8, 16>,
    links: links::Links,
    /// Items that are gone but still take memory, more or less.
    dead: u32,
    generation: u32,
}

impl Tree {
    /// A tree in which nothing is known yet.
    pub(crate) fn new(root: Location) -> Self {
        let mut tree = Self::blank(Arc::new(root));
        let region = Region::of(&tree.root);
        let title = tree.root.title();
        tree.add_root(title.as_bytes(), region);
        tree
    }

    /// Not even the top is in it. Takes no memory, and nothing can be asked of it.
    pub(crate) fn blank(root: Arc<Location>) -> Self {
        Self {
            nodes: Nodes::default(),
            folders: Chunks::default(),
            folder_count: 0,
            names: Chunks::default(),
            links: links::Links::default(),
            dead: 0,
            generation: 0,
            root,
        }
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.nodes.len() == 0
    }

    /// The place that was scanned.
    pub fn root(&self) -> &Location {
        &self.root
    }

    /// Changes when the items were numbered anew, which only a rescan does. Forget every [`NodeId`] then.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    fn folder(&self, node: NodeId) -> Option<&Folder> {
        self.is_folder(node)
            .then(|| self.folders.get(self.nodes.disk(node.0)))
    }

    /// Whether it is a folder that can be entered. Links to folders can't.
    pub fn is_folder(&self, node: NodeId) -> bool {
        self.nodes.flags(node.0).contains(Flags::FOLDER)
    }

    /// The name. That of the top is its title: `Local Disk (C:)` is up to the UI, here it is `C:`.
    pub fn name(&self, node: NodeId) -> NameRef<'_> {
        let (at, len) = self.nodes.name(node.0);
        NameRef::from_wtf8(self.names.slice(at, len)).unwrap_or(NameRef::new(""))
    }

    /// The name as text.
    pub fn display(&self, node: NodeId) -> Cow<'_, str> {
        self.name(node).display()
    }

    /// The folder an item is in. `None` for the top.
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        let inside = self.nodes.inside(node.0);
        (inside != NONE).then(|| NodeId(self.folders.get(inside).node))
    }

    /// The folders above an item, from the inside out. The last is the top.
    pub fn ancestors(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.parent(node), |up| self.parent(*up))
    }

    /// What is in a folder, in no particular order. Nothing for files and links.
    pub fn children(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let (first, count) = self.folder(node).map_or((0, 0), |f| (f.first, f.count));
        (first..first + count)
            .filter(|id| !self.nodes.flags(*id).contains(Flags::DEAD))
            .map(NodeId)
    }

    /// Whether the item is still there.
    pub fn is_live(&self, node: NodeId) -> bool {
        node.0 < self.nodes.len()
            && std::iter::once(node)
                .chain(self.ancestors(node))
                .all(|node| !self.nodes.flags(node.0).contains(Flags::DEAD))
    }

    /// What it takes. Nothing for a file that is counted under another name.
    pub fn usage(&self, node: NodeId) -> Usage {
        match self.folder(node) {
            Some(folder) => folder.usage,
            None if self.is_counted_elsewhere(node) => Usage {
                files: 1,
                ..Usage::default()
            },
            None => Usage {
                size: self.nodes.size(node.0),
                on_disk: self.on_disk(node),
                files: u32::from(self.kind(node) == Kind::File),
                folders: 0,
            },
        }
    }

    /// What everything takes.
    pub fn total(&self) -> Usage {
        self.usage(NodeId::ROOT)
    }

    /// The size of a file, also if it is counted under another name. 0 for folders.
    pub fn size(&self, node: NodeId) -> u64 {
        self.nodes.size(node.0)
    }

    /// The bytes of a file on the disk, also if it is counted under another name. 0 for folders.
    pub fn on_disk(&self, node: NodeId) -> u64 {
        if self.is_folder(node) {
            return 0;
        }
        unpack(self.nodes.disk(node.0), self.nodes.size(node.0))
    }

    /// Whether it is a file with several names that is counted under another one.
    pub fn is_counted_elsewhere(&self, node: NodeId) -> bool {
        self.nodes.flags(node.0).contains(Flags::ELSEWHERE)
    }

    /// Whether the file has other names here.
    pub fn is_hard_link(&self, node: NodeId) -> bool {
        self.nodes.flags(node.0).contains(Flags::SHARED)
    }

    /// File or folder. A link to a folder is a folder, but not one that [`is_folder`](Self::is_folder).
    pub fn kind(&self, node: NodeId) -> Kind {
        let flags = self.nodes.flags(node.0);
        if flags.intersects(Flags::FOLDER | Flags::JUNCTION) {
            Kind::Folder
        } else {
            Kind::File
        }
    }

    /// The attributes that matter here: hidden, system, link, junction, and only in the cloud.
    pub fn attrs(&self, node: NodeId) -> Attrs {
        let flags = self.nodes.flags(node.0);
        [
            (Flags::HIDDEN, Attrs::HIDDEN),
            (Flags::SYSTEM, Attrs::SYSTEM),
            (Flags::LINK, Attrs::LINK),
            (Flags::JUNCTION, Attrs::JUNCTION),
            (Flags::ONLINE, Attrs::DEHYDRATED),
        ]
        .into_iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .fold(Attrs::empty(), |attrs, (_, attr)| attrs | attr)
    }

    /// When it last changed, to the second.
    pub fn modified(&self, node: NodeId) -> Time {
        match self.nodes.modified(node.0) {
            0 => Time::UNKNOWN,
            seconds => Time::from_unix(seconds.into(), 0),
        }
    }

    /// The category of a file. For folders ask the Overview, which looks at what is in them.
    pub fn category(&self, node: NodeId) -> Category {
        self.nodes.flags(node.0).category()
    }

    /// Whether a folder has been read. Files always have.
    pub fn state(&self, node: NodeId) -> FolderState {
        self.folder(node).map_or(FolderState::Read, |f| f.state)
    }

    /// The place of an item. `None` if its name can't be part of an address, as some object keys can't.
    pub fn location(&self, node: NodeId) -> Option<Location> {
        let mut path: Vec<_> = self.ancestors(node).collect();
        path.pop(); // the top, which the address starts with
        path.reverse();
        let mut at = self.root().clone();
        if node == NodeId::ROOT {
            return Some(at);
        }
        for folder in path {
            at = at.child(self.name(folder), Kind::Folder)?;
        }
        at.child(self.name(node), self.kind(node))
    }

    /// The item at a place. `None` if it is outside of the tree or unknown.
    pub fn find(&self, at: &Location) -> Option<NodeId> {
        self.find_nearest(at).ok()
    }

    /// The item at a place, or else the innermost folder on the way there that is known. `Err(None)`: outside.
    pub(crate) fn find_nearest(&self, at: &Location) -> Result<NodeId, Option<NodeId>> {
        let mut names = Vec::new();
        let mut up = at.clone();
        while !up.is_same(&self.root) {
            names.push(up.file_name().ok_or(None)?);
            up = up.parent().ok_or(None)?;
        }
        let mut node = NodeId::ROOT;
        for (left, name) in names.iter().enumerate().rev() {
            let known = |exact: bool| {
                self.children(node).find(|child| {
                    if !self.is_what_is_meant(*child, at, left == 0) {
                        return false;
                    }
                    let child = self.name(*child);
                    if exact {
                        child.as_bytes() == name.as_bytes()
                    } else {
                        child.eq_ignore_case(name.as_ref())
                    }
                })
            };
            // Only paths of disks ignore case, and even there the exact name wins.
            let any_case = || at.local().and_then(|_| known(false));
            node = known(true).or_else(any_case).ok_or(Some(node))?;
        }
        Ok(node)
    }

    /// Whether an item with the right name is also of the right kind. S3 can have an object and a folder with one name,
    /// and the address says which is meant. `last`: the address ends here, and doesn't go on inside.
    fn is_what_is_meant(&self, child: NodeId, at: &Location, last: bool) -> bool {
        match at {
            Location::S3 { key, .. } => {
                let folder = !last || key.is_empty() || key.ends_with('/');
                folder == self.is_folder(child)
            }
            _ => true,
        }
    }

    /// The items at many places, those that are known: thousands of files of one folder, which somebody deleted. Goes
    /// through each folder once, where [`find`](Self::find) for each of them would go through it thousands of times.
    pub(crate) fn find_all(&self, places: &[Location]) -> Vec<NodeId> {
        struct Wanted<'a> {
            name: Name,
            at: &'a Location,
            node: Option<NodeId>,
        }
        let key = |name: NameRef<'_>, at: &Location| match at {
            Location::Local(_) => name.case_key(),
            _ => name.to_name(),
        };
        let mut folders: HashMap<Location, HashMap<Name, Vec<Wanted>>> = HashMap::new();
        for at in places {
            if let (Some(folder), Some(name)) = (at.parent(), at.file_name()) {
                let wanted = folders.entry(folder).or_default();
                wanted
                    .entry(key(name.as_ref(), at))
                    .or_default()
                    .push(Wanted {
                        name,
                        at,
                        node: None,
                    });
            }
        }
        let mut found = Vec::new();
        for (folder, mut wanted) in folders {
            let Some(folder) = self.find(&folder) else {
                continue;
            };
            for child in self.children(folder) {
                let name = self.name(child);
                let same = wanted.get_mut(&key(name, &self.root));
                for wanted in same.into_iter().flatten() {
                    // As in `find_nearest`, the exact name wins.
                    if self.is_what_is_meant(child, wanted.at, true)
                        && (wanted.node.is_none() || wanted.name.as_ref() == name)
                    {
                        wanted.node = Some(child);
                    }
                }
            }
            found.extend(wanted.into_values().flatten().filter_map(|it| it.node));
        }
        found
    }

    /// Orders two items by their paths, folder by folder. Used for sorting thousands of items of the same size, which
    /// on a disk are the normal case, and so without allocating anything.
    pub(crate) fn compare_paths(&self, a: NodeId, b: NodeId) -> Ordering {
        let name = |node: NodeId| {
            let (at, len) = self.nodes.name(node.0);
            self.names.slice(at, len)
        };
        if self.nodes.inside(a.0) == self.nodes.inside(b.0) {
            // S3 can have a file and a folder with one name.
            let kind = |node| self.is_folder(node);
            return name(a).cmp(name(b)).then(kind(a).cmp(&kind(b)));
        }
        let up = |node| std::iter::once(node).chain(self.ancestors(node));
        let (deep_a, deep_b) = (up(a).count(), up(b).count());
        let common = deep_a.min(deep_b);
        // The first pair on the way up that is in one folder decides.
        let pairs = up(a).skip(deep_a - common).zip(up(b).skip(deep_b - common));
        let mut last = Ordering::Equal;
        for (a, b) in pairs {
            if a == b {
                break;
            }
            last = name(a).cmp(name(b)).then(last);
        }
        last.then(deep_a.cmp(&deep_b))
    }

    /// The number of items, without the top.
    pub fn len(&self) -> usize {
        let total = self.total();
        total.files as usize + total.folders as usize
    }

    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Places for items, and how many of them are lost.
    #[cfg(test)]
    pub(crate) fn slots(&self) -> (u32, u32) {
        (self.nodes.len(), self.dead)
    }

    /// Bytes of memory the tree takes, those it shares with other trees included.
    pub fn memory(&self) -> usize {
        self.nodes.bytes() + self.folders.bytes() + self.names.bytes() + self.links.bytes()
    }
}
