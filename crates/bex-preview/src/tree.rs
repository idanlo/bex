//! What is inside archives and folders.

mod archives;
mod folder;
pub(crate) mod names;

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use bex_core::{NameRef, Time, sort::natural_key};
use parking_lot::Mutex;

pub use archives::Archives;
pub use folder::Folders;

use crate::model::{TreeDoc, TreeNode, TreeSummary};

/// More items than this are counted but not listed.
const MOST: usize = 100_000;

/// Collects items in the order they are found. Ids are positions, so an item keeps its id from one
/// [`snapshot`](Builder::snapshot) to the next and the UI's opened folders stay open.
#[derive(Default)]
struct Builder {
    nodes: Vec<Item>,
    /// Folders by the folder they are in and their name.
    folders: HashMap<(Option<u32>, Arc<str>), u32>,
    /// A backslash is a character like any other, as in a tar. Otherwise it separates folders: some programs for Windows
    /// have written it into a zip.
    slash_only: bool,
    /// Counts what is not in `nodes`; the rest is worked out in `snapshot`.
    totals: TreeSummary,
}

#[derive(Clone)]
struct Item {
    parent: Option<u32>,
    name: Arc<str>,
    folder: bool,
    size: u64,
    size_unknown: bool,
    packed: Option<u64>,
    modified: Time,
}

/// What is known about an item besides its name and place.
#[derive(Clone, Copy, Default)]
struct About {
    folder: bool,
    size: u64,
    size_unknown: bool,
    packed: Option<u64>,
    modified: Time,
}

impl Builder {
    /// Adds one item. `None` when the list is full: it is then only counted.
    fn add(&mut self, parent: Option<u32>, name: &str, about: About) -> Option<u32> {
        if self.nodes.len() >= MOST {
            self.count(about);
            return None;
        }
        let name: Arc<str> = name.into();
        let id = self.nodes.len() as u32;
        if about.folder {
            self.folders.insert((parent, name.clone()), id);
        }
        self.nodes.push(Item {
            parent,
            name,
            folder: about.folder,
            size: about.size,
            size_unknown: about.size_unknown,
            packed: about.packed,
            modified: about.modified,
        });
        Some(id)
    }

    fn count(&mut self, about: About) {
        if about.folder {
            self.totals.folders += 1;
        } else {
            self.totals.files += 1;
            self.totals.size += about.size;
        }
        if let Some(packed) = about.packed {
            *self.totals.packed.get_or_insert(0) += packed;
        }
    }

    /// Adds an item by its path in an archive, with the folders it is in. Parts like `..` are shown as they are: this
    /// is only a list, and a person should see what is in there.
    fn add_path(&mut self, path: &str, about: About) {
        let slash_only = self.slash_only;
        let mut parts = path
            .split(|c| c == '/' || c == '\\' && !slash_only)
            .filter(|part| !part.is_empty() && *part != ".")
            .peekable();
        let mut parent = None;
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            if last && !about.folder {
                self.add(parent, part, about);
                return;
            }
            let known = self.folders.get(&(parent, Arc::from(part))).copied();
            let id = match known {
                Some(id) => {
                    if last && let Some(item) = self.nodes.get_mut(id as usize) {
                        item.modified = about.modified; // it was made up from a path before
                    }
                    Some(id)
                }
                None => {
                    let made_up = About {
                        folder: true,
                        ..About::default()
                    };
                    self.add(parent, part, if last { about } else { made_up })
                }
            };
            let Some(id) = id else {
                if !last {
                    self.count(about);
                    // Such a folder is not remembered, so the next file in it counts it again.
                    self.totals.cut = true;
                }
                return;
            };
            parent = Some(id);
        }
    }

    /// Adds to the size of a folder, for files in it that are only counted.
    fn add_size(&mut self, folder: Option<u32>, about: About) {
        self.count(about);
        if let Some(item) = folder.and_then(|id| self.nodes.get_mut(id as usize)) {
            item.size += about.size;
        }
    }

    /// The list as it is now, sorted, with the sizes of folders added up.
    fn snapshot(&self, complete: bool) -> Listing {
        let mut nodes: Vec<TreeNode> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(id, item)| TreeNode {
                id: id as u32,
                name: item.name.clone(),
                folder: item.folder,
                size: item.size,
                size_unknown: item.size_unknown,
                packed: item.packed,
                modified: item.modified,
                children: 0,
            })
            .collect();
        let mut totals = self.totals.clone();
        // Backwards, because what is inside always comes after the folder.
        for (at, item) in self.nodes.iter().enumerate().rev() {
            let (size, packed) = (nodes[at].size, nodes[at].packed);
            if let Some(parent) = item.parent.and_then(|id| nodes.get_mut(id as usize)) {
                parent.children += 1;
                parent.size += size;
                if let Some(packed) = packed {
                    *parent.packed.get_or_insert(0) += packed;
                }
            } else {
                // Everything is in something at the top. What was only counted is in the totals already.
                totals.size += size;
                if let Some(packed) = packed {
                    *totals.packed.get_or_insert(0) += packed;
                }
            }
            if item.folder {
                totals.folders += 1;
            } else {
                totals.files += 1;
            }
        }
        // Sizes that `add_size` gave to a folder were counted twice.
        totals.size -= self.totals_in_nodes();
        totals.complete = complete;

        let mut key = Vec::new();
        let mut order: Vec<(u32, bool, Vec<u8>, u32)> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(id, item)| {
                key.clear();
                natural_key(NameRef::new(&item.name), &mut key);
                let parent = item.parent.map_or(0, |p| p + 1);
                (parent, !item.folder, key.clone(), id as u32)
            })
            .collect();
        order.sort_unstable();
        let mut starts = vec![0u32; self.nodes.len() + 2];
        for (parent, ..) in &order {
            starts[*parent as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        Listing {
            nodes,
            order: order.into_iter().map(|(.., id)| id).collect(),
            starts,
            totals,
            asked: Mutex::default(),
        }
    }

    /// Bytes that are both in a folder's own size and in the totals.
    fn totals_in_nodes(&self) -> u64 {
        let own = |item: &Item| if item.folder { item.size } else { 0 };
        self.nodes.iter().map(own).sum()
    }
}

/// A finished list, or one state of a growing one. Never changes, so the UI can read it without waiting.
struct Listing {
    nodes: Vec<TreeNode>,
    /// All ids, by the folder they are in and then as they are shown.
    order: Vec<u32>,
    /// Where each folder's items begin in `order`. The first is for the top, folder n has n + 1.
    starts: Vec<u32>,
    totals: TreeSummary,
    asked: Mutex<HashMap<Option<u32>, Arc<[TreeNode]>>>,
}

fn nothing() -> Arc<[TreeNode]> {
    static NOTHING: OnceLock<Arc<[TreeNode]>> = OnceLock::new();
    NOTHING.get_or_init(Arc::default).clone()
}

impl TreeDoc for Listing {
    fn summary(&self) -> TreeSummary {
        self.totals.clone()
    }

    fn children(&self, parent: Option<u32>) -> Arc<[TreeNode]> {
        if let Some(known) = self.asked.lock().get(&parent) {
            return known.clone();
        }
        let at = parent.map_or(0, |id| id as usize + 1);
        let (Some(&from), Some(&to)) = (self.starts.get(at), self.starts.get(at + 1)) else {
            return nothing();
        };
        let ids = self.order.get(from as usize..to as usize);
        let nodes = ids.unwrap_or(&[]).iter();
        let children: Arc<[TreeNode]> = nodes
            .filter_map(|id| self.nodes.get(*id as usize))
            .cloned()
            .collect();
        self.asked.lock().insert(parent, children.clone());
        children
    }

    fn byte_len(&self) -> usize {
        // With their names.
        let nodes = self.nodes.len() * (size_of::<TreeNode>() + 48);
        let numbers = (self.order.len() + self.starts.len()) * size_of::<u32>();
        let asked: usize = self.asked.lock().values().map(|c| size_of_val(&**c)).sum();
        nodes + numbers + asked
    }
}

/// For tests and the command line: the whole tree as text.
#[cfg(test)]
fn draw(doc: &dyn TreeDoc) -> Vec<String> {
    fn below(doc: &dyn TreeDoc, parent: Option<u32>, path: &str, out: &mut Vec<String>) {
        for node in doc.children(parent).iter() {
            let path = format!("{path}{}{}", node.name, if node.folder { "/" } else { "" });
            out.push(format!("{path} {}", node.size));
            below(doc, Some(node.id), &path, out);
        }
    }
    let mut out = Vec::new();
    below(doc, None, "", &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: u64) -> About {
        About {
            size,
            packed: Some(size / 2),
            ..About::default()
        }
    }

    #[test]
    fn folders_are_made_up_from_paths() {
        let mut tree = Builder::default();
        tree.add_path("b/file10.txt", file(10));
        tree.add_path("b/file9.txt", file(20));
        tree.add_path("a.txt", file(1));
        tree.add_path(r"b\sub\deep.txt", file(100));
        tree.add_path(
            "b/",
            About {
                folder: true,
                modified: Time::from_unix(1, 0),
                ..About::default()
            },
        );
        tree.add_path("../evil.txt", file(3));
        tree.add_path("/", file(3));
        let listing = tree.snapshot(true);
        assert_eq!(
            draw(&listing),
            [
                "../ 3",
                "../evil.txt 3",
                "b/ 130",
                "b/sub/ 100",
                "b/sub/deep.txt 100",
                "b/file9.txt 20",
                "b/file10.txt 10",
                "a.txt 1",
            ]
        );
        let summary = listing.summary();
        assert_eq!((summary.files, summary.folders, summary.size), (5, 3, 134));
        assert_eq!(summary.packed, Some(66));
        assert!(summary.complete && !summary.cut);
        let top = listing.children(None);
        assert_eq!(top.iter().find(|n| &*n.name == "b").unwrap().children, 3);
        assert!(listing.children(Some(77)).is_empty());
    }

    #[test]
    fn ids_stay() {
        let mut tree = Builder::default();
        tree.add_path("z/1", file(1));
        let id = tree.snapshot(false).children(None)[0].id;
        tree.add_path("a/1", file(1));
        tree.add_path("z/2", file(1));
        let later = tree.snapshot(true);
        assert_eq!(later.children(Some(id)).len(), 2);
    }

    #[test]
    fn too_many_are_counted() {
        let mut tree = Builder::default();
        for i in 0..MOST as u64 + 500 {
            tree.add_path(&format!("d/{i}"), file(2));
        }
        let listing = tree.snapshot(true);
        let summary = listing.summary();
        assert_eq!(summary.files, MOST as u64 + 500);
        assert_eq!(summary.size, 2 * (MOST as u64 + 500));
        // All of them are in the numbers.
        assert!(!summary.cut);
        tree.add_path("new/1", file(2));
        assert!(tree.snapshot(true).summary().cut);
    }
}
