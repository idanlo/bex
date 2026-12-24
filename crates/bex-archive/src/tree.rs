//! What is in an archive, as folders and files with names that work on a Windows disk.
//!
//! Browsing and extracting both use this, so what is shown is what comes out. A name is decided once, when the entry
//! is added: safe characters, inside the archive, and different from all others in its folder.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{BuildHasher, BuildHasherDefault, Hasher, RandomState},
};

use bex_core::{
    entry::{Attrs, Entry, Time},
    name::Name,
};
use bex_platform::legacy::LocalTime;

use crate::names::{BadPath, Separators, fold, numbered, split};

/// Position of a folder in [`Tree::folders`].
pub(crate) type FolderId = u32;
/// The archive itself, as the folder that holds everything.
pub(crate) const TOP: FolderId = 0;

/// Text in the tree's arena.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    start: u32,
    len: u32,
}

/// When something changed, in the archive's own terms: turning a hundred thousand local times into real ones takes
/// tens of milliseconds, and most are never shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stamp {
    #[default]
    Unknown,
    Exact(Time),
    /// MS-DOS date and time, as in every zip: local, in steps of two seconds.
    Dos {
        date: u16,
        time: u16,
    },
}

impl Stamp {
    pub fn time(self) -> Time {
        match self {
            Self::Unknown => Time::UNKNOWN,
            Self::Exact(time) => time,
            Self::Dos { date: 0, time: _ } => Time::UNKNOWN,
            Self::Dos { date, time } => LocalTime {
                year: 1980 + (date >> 9),
                month: (date >> 5 & 0xF) as u8,
                day: (date & 0x1F) as u8,
                hour: (time >> 11) as u8,
                minute: (time >> 5 & 0x3F) as u8,
                second: ((time & 0x1F) * 2) as u8,
            }
            .to_time(),
        }
    }
}

/// What an entry is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum What {
    #[default]
    File,
    /// A symbolic link, a device or something else that Bex doesn't create.
    Link,
    /// Another name for an earlier file of the same archive, by its position in [`Tree::items`].
    HardLink(u32),
}

/// A file in the archive. The fields after `attrs` belong to the format that made it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Item {
    /// Set by the tree, like the name.
    pub folder: FolderId,
    pub name: Span,
    pub what: What,
    /// Unpacked, as the archive declares it.
    pub size: u64,
    pub stamp: Stamp,
    /// Read-only, hidden and system.
    pub attrs: Attrs,
    /// Bytes it takes in the archive. 0 where files are packed together.
    pub packed: u64,
    /// Zip: where its local header is. Tar: where its data is. 7z: its number.
    pub at: u64,
    /// Zip: where its central record is.
    pub record: u64,
    pub crc: u32,
    pub method: u16,
    pub flags: u16,
}

pub(crate) struct Folder {
    pub parent: FolderId,
    name: Span,
    pub stamp: Stamp,
    pub attrs: Attrs,
}

/// A hash is a fine key as it is.
#[derive(Default)]
pub(crate) struct AsIs(u64);

impl Hasher for AsIs {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!("keys are u64");
    }
    fn write_u64(&mut self, key: u64) {
        self.0 = key;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Node {
    Folder(FolderId),
    Item(u32),
}

/// Why an entry is not in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its path leads out of the archive.
    Outside,
    /// Its path has too many folders or characters.
    TooLong,
    /// It has no name.
    Nameless,
    /// The tree is full.
    TooMany,
}

impl From<BadPath> for Refused {
    fn from(why: BadPath) -> Self {
        match why {
            BadPath::Outside => Self::Outside,
            BadPath::TooLong => Self::TooLong,
        }
    }
}

/// Where an entry went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Added {
    Folder(FolderId),
    Item(u32),
}

pub(crate) struct Tree {
    text: String,
    pub folders: Vec<Folder>,
    pub items: Vec<Item>,
    /// By folder and name, ignoring case. The keys are hashes: two names with the same one would only make the second
    /// get a number it didn't need.
    nodes: HashMap<u64, Node, BuildHasherDefault<AsIs>>,
    /// Folders that couldn't have their own name because a file has it, by the key of that name.
    renamed: HashMap<u64, FolderId>,
    /// The last number given to a name, so that a thousand files of the same name don't count up a thousand times.
    numbers: HashMap<u64, u32>,
    hashing: RandomState,
    separators: Separators,
    /// Unpacked size of all files.
    pub bytes: u64,
    /// The folder of the last entry and its original path: most entries have the same one as the entry before.
    last: (String, FolderId),
    children: Option<Children>,
}

/// The contents of every folder, one after the other.
struct Children {
    folders: Lists,
    items: Lists,
}

#[derive(Default)]
struct Lists {
    /// Where each folder's part of `all` starts, and the end of the last one.
    starts: Vec<u32>,
    all: Vec<u32>,
}

impl Lists {
    fn new(folders: usize, parents: impl Iterator<Item = (u32, FolderId)> + Clone) -> Self {
        let mut starts = vec![0u32; folders + 1];
        for (_, parent) in parents.clone() {
            starts[parent as usize + 1] += 1;
        }
        for i in 0..folders {
            starts[i + 1] += starts[i];
        }
        let mut next = starts.clone();
        let mut all = vec![0; starts[folders] as usize];
        for (child, parent) in parents {
            all[next[parent as usize] as usize] = child;
            next[parent as usize] += 1;
        }
        Self { starts, all }
    }

    fn of(&self, folder: FolderId) -> &[u32] {
        let folder = folder as usize;
        &self.all[self.starts[folder] as usize..self.starts[folder + 1] as usize]
    }
}

/// More entries than this are refused. They would need more than a gigabyte of memory.
const MOST: usize = 10_000_000;
/// So are more letters in all names together. An honest archive needs about 20 for each name, and in a packed tar
/// a name of 255 costs a hostile one next to nothing.
const MOST_TEXT: usize = 256 << 20;

impl Tree {
    pub fn new(separators: Separators) -> Self {
        let top = Folder {
            parent: TOP,
            name: Span::default(),
            stamp: Stamp::Unknown,
            attrs: Attrs::empty(),
        };
        Self {
            text: String::new(),
            folders: vec![top],
            items: Vec::new(),
            nodes: HashMap::default(),
            renamed: HashMap::new(),
            numbers: HashMap::new(),
            hashing: RandomState::new(),
            separators,
            bytes: 0,
            last: (String::new(), TOP),
            children: None,
        }
    }

    pub fn reserve(&mut self, entries: usize, text: usize) {
        self.items.reserve(entries);
        self.nodes.reserve(entries);
        self.text.reserve(text);
    }

    fn key(&self, folder: FolderId, name: &str) -> u64 {
        let mut hasher = self.hashing.build_hasher();
        hasher.write_u32(folder);
        let mut buffer = [0; 64];
        let mut used = 0;
        fold(name, |c| {
            if used + 4 > buffer.len() {
                hasher.write(&buffer[..used]);
                used = 0;
            }
            used += c.encode_utf8(&mut buffer[used..]).len();
        });
        hasher.write(&buffer[..used]);
        hasher.finish()
    }

    fn keep(&mut self, name: &str) -> Option<Span> {
        let start = self.text.len();
        if start + name.len() > MOST_TEXT {
            return None;
        }
        self.text.push_str(name);
        Some(Span {
            start: start as u32,
            len: name.len() as u32,
        })
    }

    fn text(&self, span: Span) -> &str {
        &self.text[span.start as usize..][..span.len as usize]
    }

    /// The name to use, and its key: the given one, or with a number if something else has it.
    fn unique<'a>(&mut self, folder: FolderId, name: &'a str) -> (Cow<'a, str>, u64) {
        let key = self.key(folder, name);
        if !self.nodes.contains_key(&key) {
            return (name.into(), key);
        }
        let mut number = self.numbers.get(&key).copied().unwrap_or(1);
        loop {
            number += 1;
            let other = numbered(name, number);
            let other_key = self.key(folder, &other);
            if !self.nodes.contains_key(&other_key) {
                self.numbers.insert(key, number);
                return (other.into(), other_key);
            }
        }
    }

    fn folder(&mut self, parent: FolderId, name: &str) -> Result<FolderId, Refused> {
        let wanted = self.key(parent, name);
        if let Some(Node::Folder(id)) = self.nodes.get(&wanted) {
            return Ok(*id);
        }
        if let Some(&id) = self.renamed.get(&wanted) {
            return Ok(id);
        }
        if self.folders.len() + self.items.len() >= MOST {
            return Err(Refused::TooMany);
        }
        let (unique, key) = self.unique(parent, name);
        let id = self.folders.len() as FolderId;
        if key != wanted {
            self.renamed.insert(wanted, id);
        }
        let name = self.keep(&unique).ok_or(Refused::TooMany)?;
        self.folders.push(Folder {
            parent,
            name,
            stamp: Stamp::Unknown,
            attrs: Attrs::empty(),
        });
        self.nodes.insert(key, Node::Folder(id));
        Ok(id)
    }

    /// Adds an entry under a path from the archive. Folders on the way are added as needed.
    ///
    /// For a folder, only time and attributes of `item` matter. A path that ends in a separator is always a folder.
    pub fn add(&mut self, path: &str, folder: bool, item: Item) -> Result<Added, Refused> {
        self.children = None;
        let ends_with = |c: char| c == '/' || (c == '\\' && self.separators == Separators::Both);
        if !folder && !path.ends_with(ends_with) {
            // Nearly always in the same folder as the entry before.
            let cut = path.rfind(ends_with).map_or(0, |at| at + 1);
            let (above, name) = path.split_at(cut);
            if self.last.0 != above {
                let mut parent = TOP;
                for name in split(above, self.separators)? {
                    parent = self.folder(parent, &name)?;
                }
                self.last = (above.to_owned(), parent);
            }
            let parent = self.last.1;
            let mut names = split(name, self.separators)?;
            let name = names.pop().ok_or(Refused::Nameless)?;
            return self.file(parent, &name, item);
        }
        let mut id = TOP;
        for name in split(path, self.separators)? {
            id = self.folder(id, &name)?;
        }
        if id == TOP {
            return Err(Refused::Nameless);
        }
        let folder = &mut self.folders[id as usize];
        (folder.stamp, folder.attrs) = (item.stamp, item.attrs);
        Ok(Added::Folder(id))
    }

    fn file(&mut self, folder: FolderId, name: &str, item: Item) -> Result<Added, Refused> {
        if self.folders.len() + self.items.len() >= MOST {
            return Err(Refused::TooMany);
        }
        let (unique, key) = self.unique(folder, name);
        let name = self.keep(&unique).ok_or(Refused::TooMany)?;
        let id = self.items.len() as u32;
        self.bytes = self.bytes.saturating_add(item.size);
        self.items.push(Item {
            folder,
            name,
            ..item
        });
        self.nodes.insert(key, Node::Item(id));
        Ok(Added::Item(id))
    }

    /// Prepares [`Self::entries`]. Call it when everything has been added.
    pub fn finish(&mut self) {
        let folders = self.folders.iter().enumerate().skip(1);
        let items = self.items.iter().enumerate();
        self.children = Some(Children {
            folders: Lists::new(
                self.folders.len(),
                folders.map(|(id, folder)| (id as u32, folder.parent)),
            ),
            items: Lists::new(
                self.folders.len(),
                items.map(|(id, item)| (id as u32, item.folder)),
            ),
        });
        self.last = (String::new(), TOP);
        self.numbers = HashMap::new();
        self.text.shrink_to_fit();
        self.items.shrink_to_fit();
        self.folders.shrink_to_fit();
    }

    pub fn item_name(&self, item: &Item) -> &str {
        self.text(item.name)
    }

    pub fn folder_name(&self, id: FolderId) -> &str {
        self.text(self.folders[id as usize].name)
    }

    /// `docs/2026/report.pdf`: the path as [`bex_core::Location::Archive`] has it.
    pub fn path(&self, node: Node) -> String {
        let (mut folder, name) = match node {
            Node::Folder(TOP) => return String::new(),
            Node::Folder(id) => (self.folders[id as usize].parent, self.folder_name(id)),
            Node::Item(id) => {
                let item = &self.items[id as usize];
                (item.folder, self.item_name(item))
            }
        };
        let mut names = vec![name];
        while folder != TOP {
            names.push(self.folder_name(folder));
            folder = self.folders[folder as usize].parent;
        }
        names.reverse();
        names.join("/")
    }

    /// Looks up a path, ignoring case.
    pub fn find(&self, path: &str) -> Option<Node> {
        let mut at = Node::Folder(TOP);
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let Node::Folder(folder) = at else {
                return None;
            };
            at = *self.nodes.get(&self.key(folder, name))?;
        }
        Some(at)
    }

    pub fn entry(&self, node: Node) -> Entry {
        match node {
            Node::Folder(id) => {
                let folder = &self.folders[id as usize];
                Entry {
                    modified: folder.stamp.time(),
                    attrs: folder.attrs | Attrs::DIRECTORY,
                    ..Entry::folder(Name::from(self.folder_name(id)))
                }
            }
            Node::Item(id) => {
                let item = &self.items[id as usize];
                let link = match item.what {
                    What::Link => Attrs::LINK,
                    What::File | What::HardLink(_) => Attrs::empty(),
                };
                Entry {
                    modified: item.stamp.time(),
                    attrs: item.attrs | link,
                    ..Entry::file(Name::from(self.item_name(item)), item.size)
                }
            }
        }
    }

    /// What is directly in a folder: its folders, then its files. Empty before [`Self::finish`].
    pub fn children(&self, folder: FolderId) -> impl Iterator<Item = Node> {
        let children = self.children.as_ref();
        let folders = children.map_or(&[][..], |c| c.folders.of(folder));
        let items = children.map_or(&[][..], |c| c.items.of(folder));
        let folders = folders.iter().map(|&id| Node::Folder(id));
        folders.chain(items.iter().map(|&id| Node::Item(id)))
    }

    /// Whether `folder` is `above` or somewhere below it.
    pub fn is_below(&self, mut folder: FolderId, above: FolderId) -> bool {
        loop {
            if folder == above {
                return true;
            }
            if folder == TOP {
                return false;
            }
            folder = self.folders[folder as usize].parent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(paths: &[&str]) -> Tree {
        let mut tree = Tree::new(Separators::Both);
        for path in paths {
            let _ = tree.add(path, false, Item::default());
        }
        tree.finish();
        tree
    }

    fn all(tree: &Tree) -> Vec<String> {
        let folders = (1..tree.folders.len()).map(|id| Node::Folder(id as u32));
        let items = (0..tree.items.len()).map(|id| Node::Item(id as u32));
        folders.chain(items).map(|node| tree.path(node)).collect()
    }

    #[test]
    fn folders_appear_as_needed() {
        let tree = tree(&["a/b/1.txt", "a/b/2.txt", "a/", "3.txt", r"a\c\4.txt", "x/"]);
        let names = |path: &str| {
            let Some(Node::Folder(id)) = tree.find(path) else {
                panic!("{path}")
            };
            let entries = tree.children(id).map(|node| tree.entry(node));
            entries
                .map(|e| e.name.display().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["a", "x", "3.txt"]);
        assert_eq!(names("a"), ["b", "c"]);
        assert_eq!(names("A/B"), ["1.txt", "2.txt"]);
        assert_eq!(names("a/c"), ["4.txt"]);
        assert!(names("x").is_empty());
        assert_eq!(tree.find("a/b/1.TXT"), Some(Node::Item(0)));
        assert_eq!(tree.find("a/b/1.txt/x"), None);
        assert_eq!(tree.find("nope"), None);
        assert_eq!(tree.path(Node::Item(3)), "a/c/4.txt");
    }

    #[test]
    fn nothing_hides_anything() {
        let tree = tree(&[
            "Readme.txt",
            "README.TXT",
            "readme (2).txt",
            "docs", // a file, and then a folder of that name
            "docs/a",
            "docs/b",
            "DOCS/A",
            "a?b",
            "a*b",
            "ÜBER",
            "über",
        ]);
        assert_eq!(
            all(&tree),
            [
                "docs (2)",
                "Readme.txt",
                "README (2).TXT",
                "readme (2) (2).txt",
                "docs",
                "docs (2)/a",
                "docs (2)/b",
                "docs (2)/A (2)",
                "a_b",
                "a_b (2)",
                "ÜBER",
                "über (2)",
            ]
        );
    }

    #[test]
    fn entries_that_have_no_place() {
        let mut tree = Tree::new(Separators::Both);
        let mut add = |path: &str, folder| tree.add(path, folder, Item::default());
        assert_eq!(add("../x", false), Err(Refused::Outside));
        assert_eq!(add("a/../../x/", true), Err(Refused::Outside));
        assert_eq!(add("", false), Err(Refused::Nameless));
        assert_eq!(add("./", true), Err(Refused::Nameless));
        assert_eq!(add("/", false), Err(Refused::Nameless));
        assert_eq!(add("..", false), Err(Refused::Outside));
        assert_eq!(add(&"a/".repeat(100_000), true), Err(Refused::TooLong));
        assert_eq!(
            add(&("a/".repeat(100_000) + "f"), false),
            Err(Refused::TooLong)
        );
        assert_eq!(add("C:/ok", false), Ok(Added::Item(0)));
        assert_eq!(tree.folders.len(), 1); // nothing was made for the ones that were refused
    }

    #[test]
    fn many_files_of_one_name() {
        let mut tree = Tree::new(Separators::Both);
        for _ in 0..20_000 {
            tree.add("same.txt", false, Item::default()).unwrap();
        }
        assert_eq!(tree.path(Node::Item(19_999)), "same (20000).txt");
    }

    #[test]
    fn dos_times() {
        let stamp = Stamp::Dos {
            date: (2026 - 1980) << 9 | 11 << 5 | 3,
            time: 14 << 11 | 20 << 5 | 15,
        };
        let local = LocalTime::from_time(stamp.time()).unwrap();
        assert_eq!((local.year, local.month, local.day), (2026, 11, 3));
        assert_eq!((local.hour, local.minute, local.second), (14, 20, 30));
        for odd in [(0, 0), (1, 0xFFFF), (0xFFFF, 0xFFFF)] {
            let _ = Stamp::Dos {
                date: odd.0,
                time: odd.1,
            }
            .time();
        }
    }
}
