//! Questions to a tree. Each is one pass over the items below a folder: about 5 ms for a million.

use std::{cmp::Reverse, collections::BinaryHeap};

use bex_core::error::ErrorKind;

use super::{Flags, FolderState, NodeId, Tree, Usage};

/// Which of the two sizes counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SizeBy {
    /// What it takes on the disk: the answer to "what fills my drive".
    #[default]
    OnDisk,
    /// What is in the files: the answer to "what would this take elsewhere", and the one for S3.
    Content,
}

impl SizeBy {
    /// The one of the two sizes.
    pub fn of(self, usage: Usage) -> u64 {
        match self {
            Self::OnDisk => usage.on_disk,
            Self::Content => usage.size,
        }
    }
}

impl Tree {
    /// The items of a folder, largest first. Equal ones are in order of their names.
    pub fn children_by_size(&self, folder: NodeId, by: SizeBy) -> Vec<NodeId> {
        let mut children: Vec<_> = self
            .children(folder)
            .map(|node| (by.of(self.usage(node)), node))
            .collect();
        children.sort_unstable_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| self.name(a.1).cmp(&self.name(b.1)))
        });
        children.into_iter().map(|(_, node)| node).collect()
    }

    /// The largest files below a folder, largest first. Files that take nothing are left out.
    pub fn largest_files(&self, below: NodeId, by: SizeBy, most: usize) -> Vec<NodeId> {
        self.largest(below, by, most, false)
    }

    /// The largest folders below a folder, largest first. A folder is there with its parents and what is in it. For a
    /// list without such repetitions see Overview.
    pub fn largest_folders(&self, below: NodeId, by: SizeBy, most: usize) -> Vec<NodeId> {
        self.largest(below, by, most, true)
    }

    fn largest(&self, below: NodeId, by: SizeBy, most: usize, folders: bool) -> Vec<NodeId> {
        // The smallest of the best so far is on top.
        let mut best = BinaryHeap::with_capacity(most.min(10_000) + 1);
        self.for_each_below(below, |node| {
            if self.is_folder(node) != folders {
                return;
            }
            let size = by.of(self.usage(node));
            if size == 0 {
                return;
            }
            let full = best.len() >= most;
            if full && best.peek().is_none_or(|Reverse((least, _))| size <= *least) {
                return;
            }
            if full {
                best.pop();
            }
            best.push(Reverse((size, Reverse(node))));
        });
        let best = best.into_sorted_vec().into_iter();
        best.map(|Reverse((_, Reverse(node)))| node).collect()
    }

    /// Calls back for everything below a folder, each folder before what is in it.
    pub fn for_each_below(&self, folder: NodeId, mut f: impl FnMut(NodeId)) {
        let mut open = vec![folder];
        while let Some(folder) = open.pop() {
            for node in self.children(folder) {
                f(node);
                if self.is_folder(node) {
                    open.push(node);
                }
            }
        }
    }

    /// The folders that couldn't be read, and why.
    pub fn unreadable(&self) -> Vec<(NodeId, ErrorKind)> {
        (0..self.folder_count)
            .filter_map(|number| {
                let folder = self.folders.get(number);
                let FolderState::Unreadable(why) = folder.state else {
                    return None;
                };
                let node = NodeId(folder.node);
                self.is_live(node).then_some((node, why))
            })
            .collect()
    }

    /// How many folders haven't been read because the scan was stopped.
    pub fn waiting(&self) -> usize {
        (0..self.folder_count)
            .filter(|number| {
                let folder = self.folders.get(*number);
                folder.state == FolderState::Waiting && self.is_live(NodeId(folder.node))
            })
            .count()
    }

    /// Whether the item or something around it is hidden or belongs to Windows, for lists that leave those out.
    pub fn is_protected(&self, node: NodeId) -> bool {
        std::iter::once(node)
            .chain(self.ancestors(node))
            .any(|node| {
                self.nodes
                    .flags(node.0)
                    .contains(Flags::HIDDEN | Flags::SYSTEM)
            })
    }
}
