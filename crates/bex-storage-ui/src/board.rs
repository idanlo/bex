//! One folder of a tree, ready to be drawn: which items the map and the list show, and every text on them.
//!
//! Looking through a tree of a million files takes milliseconds and making texts of it does too, so a board is made on a
//! background thread and never changed. The main thread only reads it.

use std::{collections::HashMap, sync::Arc};

use bex_core::{Entry, ErrorKind, Kind, Location, NameRef, entry::Time, sort::natural_key};
use bex_platform::Format;
use bex_scan::{Category, FolderState, NodeId, Overview, Show, SizeBy, Tree};
use gpui::SharedString;

use crate::text;

/// Rows of the lists of folders and files. Nobody scrolls further, and a longer list is not more of an answer.
const MOST_ROWS: usize = 200;

/// What the list beside the map holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListOf {
    /// The items on the map: files and folders that matter by themselves, never both a folder and what is in it.
    #[default]
    Items,
    /// Every folder, each with everything in it.
    Folders,
    /// Every file.
    Files,
}

impl ListOf {
    pub const ALL: [Self; 3] = [Self::Items, Self::Folders, Self::Files];

    /// The part of the automation id.
    pub fn id(self) -> &'static str {
        match self {
            Self::Items => "items",
            Self::Folders => "folders",
            Self::Files => "files",
        }
    }

    /// The text to choose it by.
    pub fn title(self) -> &'static str {
        match self {
            Self::Items => "Largest items",
            Self::Folders => "Folders",
            Self::Files => "Files",
        }
    }

    /// What a screen reader calls the list.
    pub fn name(self) -> &'static str {
        match self {
            Self::Items => "Largest items",
            Self::Folders => "Largest folders",
            Self::Files => "Largest files",
        }
    }
}

/// What a board is asked for.
#[derive(Clone)]
pub struct Order {
    pub tree: Arc<Tree>,
    /// The folder to show.
    pub place: Location,
    pub show: Show,
    pub list: ListOf,
    /// "Local Disk (C:)", "Users".
    pub name: SharedString,
    /// Bytes in use on the drive, when a whole drive is shown.
    pub used: Option<u64>,
}

/// A row of the list.
#[derive(Clone, Debug)]
pub struct Row {
    pub node: NodeId,
    pub name: SharedString,
    /// The folder it is in.
    pub folder: SharedString,
    pub size_text: SharedString,
    /// See [`Details::other_size`].
    pub other_size: Option<SharedString>,
    pub category: Category,
    /// Orders names the way Explorer does.
    pub key: Vec<u8>,
}

/// Name and size on a tile.
#[derive(Clone, Debug)]
pub struct Words {
    pub name: SharedString,
    pub size: SharedString,
}

/// What the tooltip and the screen reader say about a tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub name: SharedString,
    pub folder: SharedString,
    pub size: SharedString,
    /// "11.9%".
    pub share: SharedString,
    /// "Size 60.0 GB" beside the size on disk or "On disk 1.20 GB" beside the size, when the two are much different.
    pub other_size: Option<SharedString>,
    pub modified: Option<SharedString>,
}

/// Files in a folder that a filter hides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hidden {
    pub files: u32,
    /// How many files the folder has, hidden or not.
    pub of: u32,
    /// Bytes in those that are hidden.
    pub size: u64,
}

/// See the [module](self).
pub struct Board {
    pub tree: Arc<Tree>,
    pub at: NodeId,
    pub show: Show,
    pub overview: Overview,
    pub categories: Vec<(Category, u64, SharedString)>,
    pub list: ListOf,
    /// Largest first.
    pub rows: Vec<Row>,
    /// Bytes of the folder that is shown, without the filter.
    pub total: u64,
    pub total_text: SharedString,
    /// "1,284,906 files".
    pub files_text: SharedString,
    /// Why it couldn't be read, if it couldn't.
    pub unreadable: Option<ErrorKind>,
    /// Folders in it that couldn't be read.
    pub unreadable_below: usize,
    words: HashMap<NodeId, Words>,
    /// What shares are parts of.
    whole: u64,
    /// The same in words: "used space", "Users".
    pub whole_name: SharedString,
}

impl Board {
    /// Makes a board, on a background thread. `None` when the folder isn't in the tree, or is no folder.
    pub fn new(order: &Order, format: &dyn Format) -> Option<Self> {
        let tree = &order.tree;
        let at = tree.find(&order.place).filter(|at| tree.is_folder(*at))?;
        let show = order.show;
        let overview = Overview::new(tree, at, &show);
        let size = |bytes: u64| SharedString::from(format.size(bytes));
        let mut words = HashMap::new();
        for item in overview.largest() {
            let name = tree.display(item.node).into_owned().into();
            let size = size(item.size);
            words.insert(item.node, Words { name, size });
        }
        for group in overview.groups() {
            let name = group.label.clone().into();
            let size = size(group.size);
            words.insert(group.node, Words { name, size });
        }
        let total = show.by.of(tree.usage(at));
        let everything = !is_filter(&show);
        let unreadable = match tree.state(at) {
            FolderState::Unreadable(why) => Some(why),
            _ => None,
        };
        let (whole, whole_name) = match order.used {
            _ if !everything => (overview.size(), "what is shown".into()),
            // What is in use says how much room the files take, not how many bytes they have.
            Some(_) if show.by == SizeBy::Content => (total, "all files here".into()),
            Some(used) => (used, "used space".into()),
            None => (total, order.name.clone()),
        };
        let mut board = Self {
            tree: tree.clone(),
            at,
            show,
            categories: overview
                .categories()
                .into_iter()
                .map(|(category, bytes)| (category, bytes, size(bytes)))
                .collect(),
            list: order.list,
            rows: Vec::new(),
            total,
            total_text: size(total),
            files_text: text::files(tree.usage(at).files, format).into(),
            unreadable,
            unreadable_below: unreadable_below(tree, at).len(),
            words,
            whole,
            whole_name,
            overview,
        };
        board.rows = board.rank(format);
        Some(board)
    }

    fn rank(&self, format: &dyn Format) -> Vec<Row> {
        let found = match self.list {
            ListOf::Items => {
                let items = self.overview.largest().iter();
                items
                    .map(|item| (item.size, item.node, item.category))
                    .collect()
            }
            ListOf::Files => self.largest_files(),
            ListOf::Folders => self.largest_folders(),
        };
        let mut rows = Vec::with_capacity(found.len());
        // Most items are in the same few folders.
        let mut folders: HashMap<NodeId, SharedString> = HashMap::new();
        for (size, node, category) in found {
            let folder = self.tree.parent(node).unwrap_or(NodeId::ROOT);
            let folder = folders
                .entry(folder)
                .or_insert_with(|| self.path_of(folder))
                .clone();
            let mut key = Vec::new();
            natural_key(self.tree.name(node), &mut key);
            rows.push(Row {
                node,
                name: self.tree.display(node).into_owned().into(),
                folder,
                size_text: format.size(size).into(),
                other_size: self.other_size(node, format),
                category,
                key,
            });
        }
        rows
    }

    /// The bytes that a file counts for with this filter: the same rule as in `bex-scan`.
    fn weight(&self, file: NodeId) -> u64 {
        if self.passes(file) {
            self.show.by.of(self.tree.usage(file))
        } else {
            0
        }
    }

    /// Whether the filter lets a file through.
    fn passes(&self, file: NodeId) -> bool {
        let old_enough = self.show.unchanged_since.is_none_or(|since| {
            let modified = self.tree.modified(file);
            modified != Time::UNKNOWN && modified < since
        });
        old_enough && self.show.by.of(self.tree.usage(file)) >= self.show.at_least
    }

    fn largest_files(&self) -> Vec<(u64, NodeId, Category)> {
        let mut found = Vec::new();
        self.tree.for_each_below(self.at, |node| {
            if !self.tree.is_folder(node) {
                let size = self.weight(node);
                if size > 0 {
                    found.push((size, node));
                    // Sorting everything would take longer than the walk.
                    if found.len() >= 64 * MOST_ROWS {
                        keep_largest(&mut found);
                    }
                }
            }
        });
        keep_largest(&mut found);
        found
            .into_iter()
            .map(|(size, node)| (size, node, self.tree.category(node)))
            .collect()
    }

    /// Every folder with what is in it, of the files that are shown.
    fn largest_folders(&self) -> Vec<(u64, NodeId, Category)> {
        let tree = &self.tree;
        // Each folder comes before the ones in it, so adding up backwards adds each to the one around it once.
        let mut found: Vec<(NodeId, usize, [u64; Category::ALL.len()])> =
            vec![(self.at, 0, Default::default())];
        let mut next = 0;
        while next < found.len() {
            let folder = found[next].0;
            for node in tree.children(folder) {
                if tree.is_folder(node) {
                    found.push((node, next, Default::default()));
                } else {
                    found[next].2[tree.category(node) as usize] += self.weight(node);
                }
            }
            next += 1;
        }
        for i in (1..found.len()).rev() {
            let (_, around, shares) = found[i];
            for (to, more) in found[around].2.iter_mut().zip(shares) {
                *to += more;
            }
        }
        let mut largest: Vec<_> = found
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, (_, _, shares))| (shares.iter().sum::<u64>(), i))
            .filter(|(size, _)| *size > 0)
            .collect();
        largest.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        largest.truncate(MOST_ROWS);
        let main = |shares: &[u64; Category::ALL.len()]| {
            let best = (0..shares.len()).rev().max_by_key(|i| shares[*i]);
            best.map_or(Category::Other, |i| Category::ALL[i])
        };
        largest
            .into_iter()
            .map(|(size, i)| (size, found[i].0, main(&found[i].2)))
            .collect()
    }

    /// Name and size on a tile, for items and folders with a label.
    pub fn words(&self, node: NodeId) -> Option<&Words> {
        self.words.get(&node)
    }

    /// Whether an item can be seen: it has a tile, a label or a row of its own. Nothing else stays selected, so that
    /// "Delete" never takes what a filter hides.
    pub fn shows(&self, node: NodeId) -> bool {
        // What is below the label `Users\sam` is all of `Users`.
        let is_in_a_label = || {
            let groups = self.overview.groups().iter();
            groups
                .flat_map(|group| self.tree.ancestors(group.node))
                .any(|up| up == node)
        };
        self.words.contains_key(&node) || self.has_row(node) || is_in_a_label()
    }

    /// Whether an item is in the list beside the map.
    pub fn has_row(&self, node: NodeId) -> bool {
        self.rows.iter().any(|row| row.node == node)
    }

    /// Whether some files don't count.
    pub fn is_filtered(&self) -> bool {
        is_filter(&self.show)
    }

    /// What the filter hides in a folder. Looks at every file in it, so not on the main thread.
    pub fn hidden_in(&self, folder: NodeId) -> Hidden {
        let mut hidden = Hidden::default();
        self.tree.for_each_below(folder, |node| {
            if self.tree.is_folder(node) {
                return;
            }
            hidden.of += 1;
            if !self.passes(node) {
                hidden.files += 1;
                hidden.size += self.tree.usage(node).size;
            }
        });
        hidden
    }

    /// `C:\VMs`, or what comes nearest for something without an address.
    pub fn path_of(&self, node: NodeId) -> SharedString {
        match self.tree.location(node) {
            Some(place) => place.to_string().into(),
            None => self.tree.display(node).into_owned().into(),
        }
    }

    /// What stands for a folder that somebody came out of: the folder itself if it has a tile, or else what it is in that
    /// has one. The ring on the map is then around what is selected, and "Delete" doesn't take something inside of it.
    pub fn shown_for(&self, node: NodeId) -> NodeId {
        let mut nearest = node;
        for up in std::iter::once(node).chain(self.tree.ancestors(node)) {
            if up == self.at {
                break;
            }
            nearest = up;
            if self.words.contains_key(&up) {
                break;
            }
        }
        nearest
    }

    /// The size that isn't shown, if it is much different. In S3 both are the same.
    fn other_size(&self, node: NodeId, format: &dyn Format) -> Option<SharedString> {
        let usage = self.tree.usage(node);
        text::sizes_differ(usage.size, usage.on_disk).then(|| {
            match self.show.by {
                SizeBy::OnDisk => format!("Size {}", format.size(usage.size)),
                SizeBy::Content => format!("On disk {}", format.size(usage.on_disk)),
            }
            .into()
        })
    }

    /// "11.9%" of what is shown.
    pub fn share(&self, size: u64) -> String {
        text::share(size, self.whole)
    }

    /// What there is to say about an item. Reads a few names of the tree and nothing else, so it is quick.
    pub fn details(&self, node: NodeId, size: u64, format: &dyn Format) -> Details {
        let folder = self.tree.parent(node).map(|folder| self.path_of(folder));
        let modified = self.tree.modified(node);
        Details {
            name: self.tree.display(node).into_owned().into(),
            folder: folder.unwrap_or_default(),
            size: format.size(size).into(),
            share: self.share(size).into(),
            other_size: self.other_size(node, format),
            // Of a folder it says when something was put in or taken out, which people take for something else.
            modified: (modified.is_known() && !self.tree.is_folder(node))
                .then(|| format!("Modified {}", format.date_time(modified)).into()),
        }
    }

    /// The same for the tile of the small items of a folder.
    pub fn details_of_rest(
        &self,
        folder: NodeId,
        count: u32,
        size: u64,
        format: &dyn Format,
    ) -> Details {
        Details {
            name: text::smaller_items(count, format).into(),
            folder: self.path_of(folder),
            size: format.size(size).into(),
            share: self.share(size).into(),
            other_size: None,
            modified: None,
        }
    }

    /// An item the way a list of files has it, for the preview and for deleting.
    pub fn entry(&self, node: NodeId) -> Entry {
        let tree = &self.tree;
        let usage = tree.usage(node);
        let mut entry = Entry::new(tree.name(node).to_name(), tree.kind(node));
        // A folder's size is not known to a list of files, and these are what Properties calls size.
        (entry.size, entry.allocated) = if tree.is_folder(node) {
            (usage.size, Some(usage.on_disk))
        } else {
            (tree.size(node), Some(tree.on_disk(node)))
        };
        entry.modified = tree.modified(node);
        entry.attrs = tree.attrs(node);
        entry
    }

    /// Whether Windows itself uses a file, so that deleting it can't work.
    pub fn is_in_use_by_windows(&self, node: NodeId) -> bool {
        const FILES: [&str; 3] = ["pagefile.sys", "hiberfil.sys", "swapfile.sys"];
        let on_drive = self.tree.parent(node) == Some(NodeId::ROOT)
            && self.tree.root().local().is_some_and(|root| root.is_root());
        let name = self.tree.name(node);
        on_drive
            && self.tree.kind(node) == Kind::File
            && FILES
                .into_iter()
                .any(|file| name.eq_ignore_case(NameRef::new(file)))
    }
}

fn is_filter(show: &Show) -> bool {
    show.at_least > 0 || show.unchanged_since.is_some()
}

/// The folders in a folder that couldn't be read, itself included.
pub fn unreadable_below(tree: &Tree, folder: NodeId) -> Vec<(NodeId, ErrorKind)> {
    let mut found = tree.unreadable();
    if folder != NodeId::ROOT {
        found.retain(|(node, _)| *node == folder || tree.ancestors(*node).any(|up| up == folder));
    }
    found
}

fn keep_largest(found: &mut Vec<(u64, NodeId)>) {
    found.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.truncate(MOST_ROWS);
}
