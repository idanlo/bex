//! What matters in a folder: the few hundred items that the map and the list of largest items show.
//!
//! The map has two levels. Folders directly in the place that is shown become groups with a label. A group doesn't
//! show what is directly in it, but what is worth knowing about: `repos` and not `source` with 98% of it, a disk image
//! and not the five folders around it. So one look answers the question, without opening one folder after another.

use std::{
    cmp::{Ordering, Reverse},
    collections::BinaryHeap,
};

use bex_core::entry::Time;
use hashbrown::HashMap;

use crate::{
    category::{Category, Region},
    map::{Area, MapStyle, Rect, Tile, TileKind, fit},
    tree::{NodeId, SizeBy, Tree},
};

/// Tiles there are at most, those for smaller items included.
const MOST_TILES: usize = 400;
/// The part of everything below which an item isn't looked at: a quarter of a tile on a 4K screen.
const CRUMB: u64 = 20_000;
/// The part of everything that makes a tile of its own in a window of usual size.
const VISIBLE: u64 = 1_000;
/// A folder with less than this part of everything gets no label.
const GROUP: u64 = 100;
/// So many items are listed whatever their part is, if there are as many. A folder with a hundred thousand files of the
/// same size has nothing but crumbs.
const LEAST_ITEMS: usize = 100;

/// Which files count, and how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Show {
    /// Which size.
    pub by: SizeBy,
    /// Only files with at least so many bytes, in the size that `by` says. 0: all.
    pub at_least: u64,
    /// Only files that haven't changed since then.
    pub unchanged_since: Option<Time>,
}

impl Show {
    fn is_everything(&self) -> bool {
        self.at_least == 0 && self.unchanged_since.is_none()
    }

    /// The bytes that a file counts for.
    fn weight(&self, tree: &Tree, file: NodeId) -> u64 {
        let size = self.by.of(tree.usage(file));
        let old_enough = self.unchanged_since.is_none_or(|since| {
            let modified = tree.modified(file);
            modified != Time::UNKNOWN && modified < since
        });
        if size >= self.at_least && old_enough {
            size
        } else {
            0
        }
    }
}

/// Bytes in each category, in the order of [`Category::ALL`].
type Shares = [u64; Category::ALL.len()];

/// A file or folder that matters by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Which one.
    pub node: NodeId,
    /// Its bytes, of the files that are [shown](Show).
    pub size: u64,
    /// What most of it is.
    pub category: Category,
    shares: Shares,
}

/// Items that are too small to matter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    /// How many. Folders count as one.
    pub count: u32,
    /// Bytes of all of them.
    pub size: u64,
    shares: Shares,
}

/// A folder with a label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The folder to go to. If nearly everything is further down, that is the folder there.
    pub node: NodeId,
    /// Its path from the place that is shown: `Users\sam`.
    pub label: String,
    /// Bytes of everything in it.
    pub size: u64,
    /// What most of it is.
    pub category: Category,
    /// Where its items are in [`Overview::largest`]'s order.
    items: Vec<usize>,
    rest: Rest,
}

impl Group {
    /// What is in it besides the items that [`Overview::largest`] has.
    pub fn rest(&self) -> &Rest {
        &self.rest
    }
}

/// What matters in one folder of a [`Tree`]. Making one takes milliseconds, so do it on a worker thread whenever there
/// is a new tree. After that everything is instant.
#[derive(Clone, Debug)]
pub struct Overview {
    at: NodeId,
    size: u64,
    shares: Shares,
    /// Largest first.
    items: Vec<Item>,
    groups: Vec<Group>,
    /// Items that are not in a group.
    loose: Vec<usize>,
    rest: Rest,
}

impl Overview {
    /// Looks at a folder of a tree. For something that isn't there any more, or not a folder, there is nothing to show.
    pub fn new(tree: &Tree, at: NodeId, show: &Show) -> Self {
        let mut picker = Picker::new(tree, at, show);
        picker.pick();
        picker.finish()
    }

    /// The folder this is about.
    pub fn at(&self) -> NodeId {
        self.at
    }

    /// Bytes of everything that is shown.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The categories that are there, largest first, for the bar and the legend. Together they are [`size`](Self::size).
    pub fn categories(&self) -> Vec<(Category, u64)> {
        let mut found: Vec<_> = Category::ALL
            .into_iter()
            .zip(self.shares)
            .filter(|(_, size)| *size > 0)
            .collect();
        found.sort_by_key(|(_, size)| Reverse(*size));
        found
    }

    /// The items that matter by themselves, largest first. There is never a folder and also something in it.
    ///
    /// Not all of them have a tile: that depends on the size of the map.
    pub fn largest(&self) -> &[Item] {
        &self.items
    }

    /// What is left besides [`largest`](Self::largest) and [`groups`](Self::groups): directly in the place that is shown,
    /// and too small.
    pub fn rest(&self) -> &Rest {
        &self.rest
    }

    /// The folders with a label, largest first.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// The label of a [`TileKind::Group`].
    pub fn label(&self, node: NodeId) -> Option<&str> {
        let group = self.groups.iter().find(|group| group.node == node)?;
        Some(&group.label)
    }

    /// The tiles of the map. Microseconds.
    ///
    /// The same area always gives the same tiles, but one that is a pixel wider can give others: where a strip of tiles
    /// ends jumps from one item to the next. So while a person drags the edge of the window, use
    /// [`stretch`](crate::map::stretch) on the tiles that are there, and this when the size has settled.
    pub fn layout(&self, area: Rect, style: &MapStyle) -> Vec<Tile> {
        enum Top<'a> {
            Group(&'a Group),
            Item(&'a Item),
        }
        let groups = self.groups.iter().map(Top::Group);
        let loose = self.loose.iter().map(|i| Top::Item(&self.items[*i]));
        let mut top: Vec<_> = groups.chain(loose).collect();
        let size = |top: &Top| match top {
            Top::Group(group) => group.size,
            Top::Item(item) => item.size,
        };
        top.sort_by_key(|top| Reverse(size(top))); // stable, and both were in a fixed order
        let sizes: Vec<_> = top.iter().map(size).collect();
        let area = Area::around(area, style);
        let least = f64::from(style.least + style.gap);
        let (mut areas, mut inner) = (Vec::new(), Vec::new());
        let shown = fit(&sizes, self.rest.size, area, least, &mut areas);
        let mut tiles = Vec::with_capacity(self.items.len() + self.groups.len() + 1);
        for (top, area) in top.iter().zip(&areas[..shown]) {
            match top {
                Top::Item(item) => tiles.push(item.tile(area.to_rect(style))),
                Top::Group(group) => self.lay_group(group, *area, style, &mut inner, &mut tiles),
            }
        }
        let mut rest = self.rest.clone();
        for top in &top[shown..] {
            match top {
                Top::Item(item) => rest.take(1, item.size, &item.shares),
                Top::Group(group) => rest.take(1, group.size, &self.shares_of(group)),
            }
        }
        tiles.extend(rest.tile(self.at, areas.get(shown), style));
        tiles
    }

    fn lay_group(
        &self,
        group: &Group,
        area: Area,
        style: &MapStyle,
        areas: &mut Vec<Area>,
        tiles: &mut Vec<Tile>,
    ) {
        let label = f64::from(style.label);
        let least = f64::from(style.least + style.gap);
        let whole = Tile {
            rect: area.to_rect(style),
            kind: TileKind::Group,
            node: group.node,
            size: group.size,
            category: group.category,
        };
        // Without room for a label and tiles below it, the folder is a tile itself. The same if none of its items is
        // large enough to be seen.
        if area.w < 4.0 * least || area.h < label + 2.0 * least {
            let kind = TileKind::Item;
            tiles.push(Tile { kind, ..whole });
            return;
        }
        let below = area.below_label(style);
        let items = || group.items.iter().map(|i| &self.items[*i]);
        let sizes: Vec<_> = items().map(|item| item.size).collect();
        let shown = fit(&sizes, group.rest.size, below, least, areas);
        if shown == 0 {
            let kind = TileKind::Item;
            tiles.push(Tile { kind, ..whole });
            return;
        }
        tiles.push(whole);
        for (item, area) in items().zip(&areas[..shown]) {
            tiles.push(item.tile(area.to_rect(style)));
        }
        let mut rest = group.rest.clone();
        for item in items().skip(shown) {
            rest.take(1, item.size, &item.shares);
        }
        tiles.extend(rest.tile(group.node, areas.get(shown), style));
    }

    fn shares_of(&self, group: &Group) -> Shares {
        let mut all = group.rest.shares;
        for item in &group.items {
            add(&mut all, &self.items[*item].shares);
        }
        all
    }
}

impl Item {
    fn tile(&self, rect: Rect) -> Tile {
        Tile {
            rect,
            kind: TileKind::Item,
            node: self.node,
            size: self.size,
            category: self.category,
        }
    }
}

impl Rest {
    fn take(&mut self, count: u32, size: u64, shares: &Shares) {
        self.count += count;
        self.size += size;
        add(&mut self.shares, shares);
    }

    fn tile(&self, node: NodeId, area: Option<&Area>, style: &MapStyle) -> Option<Tile> {
        let rect = area?.to_rect(style);
        // Even if it is all there is, and the window is as low as that.
        let visible = self.size > 0 && rect.w >= 2.0 && rect.h >= 2.0;
        visible.then_some(Tile {
            rect,
            kind: TileKind::Rest { count: self.count },
            node,
            size: self.size,
            category: main_category(&self.shares),
        })
    }
}

fn add(to: &mut Shares, more: &Shares) {
    for (to, more) in to.iter_mut().zip(more) {
        *to += more;
    }
}

/// The largest of the categories. The first of equals, so that it doesn't change by itself.
fn main_category(shares: &Shares) -> Category {
    let mut best = (0, Category::Other);
    for (category, size) in Category::ALL.into_iter().zip(*shares) {
        if size > best.0 {
            best = (size, category);
        }
    }
    best.1
}

/// A folder that is opened: directly in the place that is shown, or something in such a folder.
struct Pool {
    /// The folder at the top of it. `None` for the place itself.
    folder: Option<NodeId>,
    items: Vec<(u64, NodeId)>,
    rest: Rest,
}

/// Picks the items of an [`Overview`].
struct Picker<'a> {
    tree: &'a Tree,
    at: NodeId,
    show: &'a Show,
    /// Bytes of the files that are shown, by folder. Only with a filter: otherwise the tree has them.
    filtered: Option<HashMap<NodeId, u64>>,
    size: u64,
    /// The first is the place itself.
    pools: Vec<Pool>,
}

impl<'a> Picker<'a> {
    fn new(tree: &'a Tree, at: NodeId, show: &'a Show) -> Self {
        let mut picker = Self {
            tree,
            at,
            show,
            filtered: None,
            size: 0,
            pools: vec![Pool {
                folder: None,
                items: Vec::new(),
                rest: Rest::default(),
            }],
        };
        if !tree.is_live(at) || !tree.is_folder(at) {
            return picker;
        }
        if !show.is_everything() {
            picker.filtered = Some(filtered_sizes(tree, at, show));
        }
        picker.size = picker.weight(at);
        picker
    }

    fn weight(&self, node: NodeId) -> u64 {
        match &self.filtered {
            Some(sizes) if self.tree.is_folder(node) => sizes.get(&node).copied().unwrap_or(0),
            Some(_) => self.show.weight(self.tree, node),
            None => self.show.by.of(self.tree.usage(node)),
        }
    }

    fn pick(&mut self) {
        if self.size == 0 {
            return;
        }
        let children = self.children(self.at).into_iter();
        let (mut children, mut crumbs): (Vec<_>, Vec<_>) =
            children.partition(|(size, _)| !self.is_crumb(*size));
        let (mut items, mut rest) = (Vec::new(), Rest::default());
        self.keep_largest(&mut children, MOST_TILES, &mut rest);
        for (size, node) in children {
            if size.saturating_mul(GROUP) >= self.size
                && self.tree.is_folder(node)
                && self.visible_in(node).saturating_mul(2) >= size
            {
                let pool = self.fill(node);
                self.pools.push(pool);
            } else {
                items.push((size, node));
            }
        }
        let listed = items.len() + self.pools.iter().map(|p| p.items.len()).sum::<usize>();
        self.keep_largest(&mut crumbs, LEAST_ITEMS.saturating_sub(listed), &mut rest);
        items.extend(crumbs);
        (self.pools[0].items, self.pools[0].rest) = (items, rest);
        self.drop_smallest();
    }

    /// Whether something is so small that nobody would see it.
    fn is_crumb(&self, size: u64) -> bool {
        size.saturating_mul(CRUMB) < self.size
    }

    /// The items of a folder that has a label.
    fn fill(&self, folder: NodeId) -> Pool {
        let mut pool = Pool {
            folder: Some(folder),
            items: Vec::new(),
            rest: Rest::default(),
        };
        let mut open = BinaryHeap::new();
        let mut next = Some(folder);
        while let Some(folder) = next.take() {
            for (size, node) in self.children(folder) {
                if self.is_crumb(size) {
                    pool.rest.take(1, size, &Shares::default());
                } else {
                    open.push((size, node));
                }
            }
            while let Some((size, node)) = open.pop() {
                if self.is_worth_opening(node, size) {
                    next = Some(node);
                    break;
                }
                pool.items.push((size, node));
            }
        }
        self.keep_largest(&mut pool.items, MOST_TILES, &mut pool.rest);
        pool
    }

    /// Whether what is in a folder says more than the folder itself.
    ///
    /// It does if most of it is one file, or if it is a big one with parts of its own. If most of it is in one of its
    /// folders, that one decides, and if the answer is no the outermost stays: it has the name that a person gave it, or
    /// that a person knows. `Microsoft Visual Studio` and not `lib`, which is seven folders further down.
    fn is_worth_opening(&self, node: NodeId, size: u64) -> bool {
        let is_big = |size: u64| size.saturating_mul(10) >= self.size;
        if self.tree.is_folder(node)
            && (self.is_repository(node) || self.is_program(node) && !is_big(size))
        {
            return false;
        }
        let (mut at, mut size) = (node, size);
        while self.tree.is_folder(at) {
            let (largest, child) = self.largest_in(at);
            let most_of_it = largest.saturating_mul(3) >= size.saturating_mul(2);
            let Some(child) = child.filter(|_| most_of_it) else {
                let visible = self.visible_in(at);
                return is_big(size) && visible.saturating_mul(3) >= size.saturating_mul(2);
            };
            (at, size) = (child, largest);
        }
        at != node
    }

    /// Whether somebody keeps the history of the folder in it. Then it is one thing, whatever its parts are.
    fn is_repository(&self, node: NodeId) -> bool {
        let is_git = |child| self.tree.name(child).as_bytes() == b".git";
        self.tree.children(node).any(is_git)
    }

    /// Whether it is what a program has installed: a folder directly in `Program Files`. Its parts have names that say
    /// nothing.
    fn is_program(&self, node: NodeId) -> bool {
        let region = |node: Option<NodeId>| {
            let number = self.tree.folder_number(node?)?;
            Some(self.tree.region(number))
        };
        let above = self.tree.parent(node);
        region(above) == Some(Region::Programs)
            && region(above.and_then(|node| self.tree.parent(node))) != Some(Region::Programs)
    }

    fn children(&self, folder: NodeId) -> Vec<(u64, NodeId)> {
        self.tree
            .children(folder)
            .map(|node| (self.weight(node), node))
            .filter(|(size, _)| *size > 0)
            .collect()
    }

    fn largest_in(&self, folder: NodeId) -> (u64, Option<NodeId>) {
        let mut best = (0, None);
        for node in self.tree.children(folder) {
            let size = self.weight(node);
            if size > best.0 {
                best = (size, Some(node));
            }
        }
        best
    }

    /// Bytes of what is directly in a folder and large enough for a tile of its own.
    fn visible_in(&self, folder: NodeId) -> u64 {
        let sizes = self.tree.children(folder).map(|node| self.weight(node));
        sizes
            .filter(|size| size.saturating_mul(VISIBLE) >= self.size)
            .sum()
    }

    /// Largest first, equal ones by their paths, so that they always come out the same way.
    fn compare(&self, a: &(u64, NodeId), b: &(u64, NodeId)) -> Ordering {
        b.0.cmp(&a.0)
            .then_with(|| self.tree.compare_paths(a.1, b.1))
    }

    /// Sorts items, and puts all but the first ones with the rest. There can be a million, so the others are not sorted.
    fn keep_largest(&self, items: &mut Vec<(u64, NodeId)>, most: usize, rest: &mut Rest) {
        if items.len() > most {
            if most > 0 {
                items.select_nth_unstable_by(most - 1, |a, b| self.compare(a, b));
            }
            for (size, _) in items.drain(most..) {
                rest.take(1, size, &Shares::default());
            }
        }
        items.sort_unstable_by(|a, b| self.compare(a, b));
    }

    /// Keeps the number of tiles below [`MOST_TILES`].
    fn drop_smallest(&mut self) {
        let most = MOST_TILES - self.pools.len();
        let mut all: Vec<_> = self
            .pools
            .iter()
            .enumerate()
            .flat_map(|(pool, p)| p.items.iter().map(move |(size, _)| (*size, Reverse(pool))))
            .collect();
        if all.len() <= most {
            return;
        }
        all.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept = vec![0; self.pools.len()];
        for (_, Reverse(pool)) in &all[..most] {
            kept[*pool] += 1;
        }
        for (pool, kept) in self.pools.iter_mut().zip(kept) {
            for (size, _) in pool.items.drain(kept..) {
                pool.rest.take(1, size, &Shares::default());
            }
        }
    }

    fn finish(mut self) -> Overview {
        let pools = std::mem::take(&mut self.pools);
        let mut all: Vec<_> = pools
            .iter()
            .enumerate()
            .flat_map(|(pool, p)| p.items.iter().map(move |(size, node)| (*size, *node, pool)))
            .collect();
        all.sort_unstable_by(|a, b| self.compare(&(a.0, a.1), &(b.0, b.1)));
        let shares = self.shares(&all, &pools);
        let (of_items, of_pools) = shares.split_at(all.len());
        let items = all
            .iter()
            .zip(of_items)
            .map(|((size, node, _), shares)| Item {
                node: *node,
                size: *size,
                category: main_category(shares),
                shares: *shares,
            })
            .collect();
        let mut overview = Overview {
            at: self.at,
            size: self.size,
            shares: shares.iter().fold(Shares::default(), |mut sum, shares| {
                add(&mut sum, shares);
                sum
            }),
            items,
            groups: Vec::new(),
            loose: Vec::new(),
            rest: Rest::default(),
        };
        for (number, (pool, shares)) in pools.into_iter().zip(of_pools).enumerate() {
            let items = (0..all.len()).filter(|i| all[*i].2 == number).collect();
            let mut rest = pool.rest;
            rest.shares = *shares;
            let Some(folder) = pool.folder else {
                (overview.loose, overview.rest) = (items, rest);
                continue;
            };
            let (node, label) = self.name_group(folder);
            let mut group = Group {
                node,
                label,
                size: self.weight(folder),
                category: Category::Other,
                items,
                rest,
            };
            group.category = main_category(&overview.shares_of(&group));
            overview.groups.push(group);
        }
        overview
    }

    /// Where a click on the label should lead, and what it says: past folders that have nothing but one other folder,
    /// or hardly anything.
    fn name_group(&self, folder: NodeId) -> (NodeId, String) {
        let size = self.weight(folder);
        let separator = if self.tree.root().local().is_some() {
            '\\'
        } else {
            '/'
        };
        let (mut node, mut label) = (folder, self.tree.display(folder).into_owned());
        loop {
            let (largest, child) = self.largest_in(node);
            let Some(child) = child.filter(|child| self.tree.is_folder(*child)) else {
                break;
            };
            // Not into something that is shown as one thing.
            if largest.saturating_mul(20) < size.saturating_mul(19)
                || !self.is_worth_opening(child, largest)
            {
                break;
            }
            node = child;
            label.push(separator);
            label.push_str(&self.tree.display(child));
        }
        (node, label)
    }

    /// Bytes by category of every item, followed by those of what is left in every pool. One pass over all files.
    fn shares(&self, items: &[(u64, NodeId, usize)], pools: &[Pool]) -> Vec<Shares> {
        let mut shares = vec![Shares::default(); items.len() + pools.len()];
        if self.size == 0 {
            return shares;
        }
        // Who has what is in these folders. An item takes everything below it, so nothing is looked up there.
        let mut owners: HashMap<NodeId, usize> = HashMap::new();
        owners.extend(items.iter().enumerate().map(|(i, (_, node, _))| (*node, i)));
        for (i, pool) in pools.iter().enumerate() {
            if let Some(folder) = pool.folder {
                owners.insert(folder, items.len() + i);
            }
        }
        let mut open = vec![(self.at, items.len())];
        while let Some((folder, owner)) = open.pop() {
            for node in self.tree.children(folder) {
                let owner = if owner >= items.len() {
                    owners.get(&node).copied().unwrap_or(owner)
                } else {
                    owner
                };
                if self.tree.is_folder(node) {
                    open.push((node, owner));
                } else {
                    let category = self.tree.category(node) as usize;
                    shares[owner][category] += self.weight(node);
                }
            }
        }
        shares
    }
}

/// What the files that a filter lets through take, by folder. Folders without any are not in it.
fn filtered_sizes(tree: &Tree, at: NodeId, show: &Show) -> HashMap<NodeId, u64> {
    let mut sizes = HashMap::new();
    let mut folders = vec![at];
    let mut next = 0;
    while let Some(folder) = folders.get(next).copied() {
        next += 1;
        let mut sum = 0;
        for node in tree.children(folder) {
            if tree.is_folder(node) {
                folders.push(node);
            } else {
                sum += show.weight(tree, node);
            }
        }
        if sum > 0 {
            sizes.insert(folder, sum);
        }
    }
    // Every folder comes after the one it is in, so backwards all of them are complete when they are added up.
    for folder in folders[1..].iter().rev() {
        if let (Some(size), Some(above)) = (sizes.get(folder).copied(), tree.parent(*folder)) {
            *sizes.entry(above).or_insert(0) += size;
        }
    }
    sizes
}

#[cfg(test)]
mod tests {
    use bex_core::testing::at;
    use hashbrown::HashSet;
    use proptest::prelude::*;

    use super::*;
    use crate::{
        map::stretch,
        testing::{DAY, tree},
    };

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;

    fn names(overview: &Overview, tree: &Tree) -> Vec<String> {
        let place = |item: &Item| tree.location(item.node).unwrap().to_string();
        overview.largest().iter().map(place).collect()
    }

    /// Roughly the disk of the mockup.
    fn disk() -> Vec<(String, u64, u64)> {
        let mut files = vec![
            (r"C:\pagefile.sys".into(), 19 * GB, 9),
            (r"C:\VMs\win-build.vhdx".into(), 48 * GB, 9),
            (r"C:\VMs\sql-test.vhdx".into(), 26 * GB, 1),
            (r"C:\Users\sam\Outlook archive.pst".into(), 15 * GB, 9),
            (
                r"C:\Users\sam\VirtualBox\base\disks\base.vhdx".into(),
                21 * GB,
                2,
            ),
            (r"C:\Users\Public\readme.txt".into(), 5, 2),
            (r"C:\boot.ini".into(), 100, 2),
        ];
        let mut many = |folder: &str, count: u64, size: u64, name: &str| {
            for i in 0..count {
                files.push((
                    format!(r"C:\{folder}\{}", name.replace('#', &i.to_string())),
                    size,
                    5,
                ));
            }
        };
        many(r"Users\sam\Videos\Recordings", 60, GB / 3, "talk #.mp4");
        many(r"Users\sam\source\repos", 300, 60 * MB, r"p#\main.rs");
        many(r"Users\sam\work\app\target\debug", 5, 5 * GB, "app#.exe");
        many(r"Users\sam\work\app\.git", 1, MB, "HEAD");
        many(r"Windows\WinSxS", 900, 12 * MB, r"amd64_#\a.dll");
        many(r"Windows\System32", 1000, 9 * MB, "#.dll");
        many(
            r"Program Files\Studio\2022\Community\VC\libs",
            100,
            180 * MB,
            "#.lib",
        );
        many(r"Program Files\Tools", 10, 100 * MB, "#.exe");
        many(r"Program Files\Common Files", 50, MB, r"#\x.dll");
        files
    }

    fn overview_of(files: &[(String, u64, u64)], show: &Show) -> (std::sync::Arc<Tree>, Overview) {
        let files: Vec<_> = files.iter().map(|(p, s, d)| (p.as_str(), *s, *d)).collect();
        let tree = tree(r"C:\", &files);
        let overview = Overview::new(&tree, NodeId::ROOT, show);
        check(&tree, &overview);
        (tree, overview)
    }

    /// What must be true for every overview.
    fn check(tree: &Tree, overview: &Overview) {
        let items = overview.largest();
        assert!(items.is_sorted_by(|a, b| a.size >= b.size));
        let nodes: HashSet<_> = items.iter().map(|item| item.node).collect();
        for item in items {
            assert!(item.size > 0);
            assert!(
                !tree
                    .ancestors(item.node)
                    .any(|above| nodes.contains(&above))
            );
            assert_eq!(item.shares.iter().sum::<u64>(), item.size);
        }
        // Everything is somewhere, once.
        let of = |list: &[usize], rest: &Rest| {
            assert_eq!(rest.shares.iter().sum::<u64>(), rest.size);
            assert_eq!(rest.size == 0, rest.count == 0);
            list.iter().map(|i| items[*i].size).sum::<u64>() + rest.size
        };
        let mut sum = of(&overview.loose, &overview.rest);
        let mut listed = overview.loose.len();
        for group in overview.groups() {
            assert_eq!(of(&group.items, &group.rest), group.size, "{}", group.label);
            sum += group.size;
            listed += group.items.len();
        }
        assert_eq!((sum, listed), (overview.size(), items.len()));
        let categories: u64 = overview.categories().iter().map(|(_, size)| size).sum();
        assert_eq!(categories, overview.size());
    }

    fn check_tiles(overview: &Overview, area: Rect, style: &MapStyle) -> Vec<Tile> {
        let tiles = overview.layout(area, style);
        let pixel = 1.0 / style.scale;
        let shown = |tile: &&Tile| tile.kind != TileKind::Group;
        assert!(tiles.iter().filter(shown).count() <= MOST_TILES);
        let mut whole = 0;
        let mut inside: Option<Rect> = None;
        for (i, tile) in tiles.iter().enumerate() {
            let r = tile.rect;
            assert!(
                r.x >= area.x - 0.01 && r.x + r.w <= area.x + area.w + pixel,
                "{r:?}"
            );
            assert!(
                r.y >= area.y - 0.01 && r.y + r.h <= area.y + area.h + pixel,
                "{r:?}"
            );
            if tile.kind == TileKind::Item {
                assert!(r.w.min(r.h) >= style.least - 1.2, "{r:?}");
            }
            for other in tiles[..i].iter().filter(shown).filter(|_| shown(&tile)) {
                let o = other.rect;
                let apart =
                    r.x >= o.x + o.w || o.x >= r.x + r.w || r.y >= o.y + o.h || o.y >= r.y + r.h;
                assert!(apart, "{r:?} covers {o:?}");
            }
            // Tiles after a label are below it, until the group is over.
            if tile.kind == TileKind::Group {
                inside = Some(r);
            } else if inside.is_none_or(|group| !group.contains(r.x, r.y)) {
                inside = None;
            }
            if inside.is_none() || tile.kind == TileKind::Group {
                whole += tile.size;
            }
        }
        assert!(whole <= overview.size());
        tiles
    }

    #[test]
    fn the_disk_of_the_mockup() {
        let (tree, overview) = overview_of(&disk(), &Show::default());
        let label = |group: &Group| group.label.clone();
        let groups: Vec<_> = overview.groups().iter().map(label).collect();
        assert_eq!(groups, [r"Users\sam", "VMs", "Windows", "Program Files"]);
        let names = names(&overview, &tree);
        assert_eq!(
            names[..12],
            [
                r"C:\VMs\win-build.vhdx",
                r"C:\VMs\sql-test.vhdx",
                r"C:\Users\sam\work\app", // a repository, large as it is
                r"C:\Users\sam\VirtualBox\base\disks\base.vhdx",
                r"C:\Users\sam\Videos",
                r"C:\pagefile.sys",
                r"C:\Program Files\Studio", // as large as the next one
                r"C:\Users\sam\source",
                r"C:\Users\sam\Outlook archive.pst",
                r"C:\Windows\WinSxS",
                r"C:\Windows\System32",
                r"C:\Program Files\Tools",
            ]
        );
        let category = |name: &str| {
            let node = tree.find(&at(name)).unwrap();
            let item = overview.largest().iter().find(|item| item.node == node);
            item.unwrap().category
        };
        assert_eq!(category(r"C:\Users\sam\Videos"), Category::Media);
        assert_eq!(category(r"C:\Users\sam\source"), Category::Code);
        assert_eq!(category(r"C:\Program Files\Studio"), Category::Apps);
        assert_eq!(category(r"C:\Windows\WinSxS"), Category::Other);

        let area = Rect::new(265.0, 218.0, 851.0, 644.0);
        let tiles = check_tiles(&overview, area, &MapStyle::default());
        let sam = tree.find(&at(r"C:\Users\sam")).unwrap();
        assert_eq!((tiles[0].node, tiles[0].kind), (sam, TileKind::Group));
        assert_eq!(overview.label(sam), Some(r"Users\sam"));
        assert_eq!((tiles[0].rect.x, tiles[0].rect.y), (area.x, area.y));
        assert_eq!(tiles[1].rect.y, area.y + 22.0);
        assert_eq!(tiles, overview.layout(area, &MapStyle::default()));
    }

    #[test]
    fn inside_a_folder() {
        let (tree, _) = overview_of(&disk(), &Show::default());
        let windows = tree.find(&at(r"C:\Windows")).unwrap();
        let overview = Overview::new(&tree, windows, &Show::default());
        check(&tree, &overview);
        // Both are crumbs all the way down, so nothing is hidden behind a label.
        assert!(overview.groups().is_empty());
        assert_eq!(
            names(&overview, &tree),
            [r"C:\Windows\WinSxS", r"C:\Windows\System32"]
        );
        let system = tree.find(&at(r"C:\Windows\System32")).unwrap();
        let overview = Overview::new(&tree, system, &Show::default());
        check(&tree, &overview);
        assert_eq!(overview.largest().len(), 399);
        let tiles = check_tiles(
            &overview,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            &MapStyle::default(),
        );
        let rest = tiles.last().unwrap();
        assert_eq!(
            rest.kind,
            TileKind::Rest {
                count: 1000 - (tiles.len() as u32 - 1)
            }
        );
        assert_eq!((rest.node, rest.category), (system, Category::Other));
        // Not a folder, and nothing at all.
        let file = tree.find(&at(r"C:\pagefile.sys")).unwrap();
        for node in [file, NodeId(9_999_999)] {
            let overview = Overview::new(&tree, node, &Show::default());
            assert!(overview.size() == 0 && overview.largest().is_empty());
            assert!(overview.categories().is_empty());
            assert!(
                overview
                    .layout(Rect::new(0.0, 0.0, 800.0, 600.0), &MapStyle::default())
                    .is_empty()
            );
        }
    }

    #[test]
    fn filters() {
        let large = Show {
            at_least: GB,
            ..Show::default()
        };
        let (tree, overview) = overview_of(&disk(), &large);
        assert_eq!(overview.size(), (19 + 48 + 26 + 15 + 21 + 25) * GB);
        assert_eq!(overview.largest().len(), 6, "{:?}", names(&overview, &tree));
        let old = Show {
            unchanged_since: Some(Time::from_unix(3 * DAY as i64, 0)),
            ..large
        };
        let overview = Overview::new(&tree, NodeId::ROOT, &old);
        check(&tree, &overview);
        assert_eq!(overview.size(), (26 + 21) * GB);
        let none = Show {
            at_least: u64::MAX,
            ..old
        };
        let overview = Overview::new(&tree, NodeId::ROOT, &none);
        assert!(overview.size() == 0 && overview.largest().is_empty());
    }

    #[test]
    fn equal_sizes_have_a_fixed_order() {
        let files: Vec<_> = (0..40)
            .map(|i| (format!(r"C:\{:02}\x", (i * 7) % 40), MB, 1))
            .collect();
        let (tree, first) = overview_of(&files, &Show::default());
        let sorted = names(&first, &tree);
        assert!(sorted.is_sorted(), "{sorted:?}");
        let reversed: Vec<_> = files.into_iter().rev().collect();
        let (tree, second) = overview_of(&reversed, &Show::default());
        assert_eq!(names(&second, &tree), sorted);
    }

    /// A folder in which nothing stands out still has a list.
    #[test]
    fn nothing_but_crumbs() {
        let count = 2 * CRUMB as usize;
        let files: Vec<_> = (0..count)
            .map(|i| (format!(r"C:\{:05}.txt", (i * 7) % count), 4096, 1))
            .collect();
        let (tree, overview) = overview_of(&files, &Show::default());
        let expected: Vec<_> = (0..LEAST_ITEMS)
            .map(|i| format!(r"C:\{i:05}.txt"))
            .collect();
        assert_eq!(names(&overview, &tree), expected);
        assert_eq!(overview.rest().count as usize, count - LEAST_ITEMS);
        let area = Rect::new(0.0, 0.0, 800.0, 600.0);
        let tiles = check_tiles(&overview, area, &MapStyle::default());
        let count = count as u32;
        assert_eq!((tiles.len(), tiles[0].kind), (1, TileKind::Rest { count }));

        // Next to something large they come after it, and what is in groups counts.
        let mut files = disk();
        files.extend((0..200).map(|i| (format!(r"C:\{i:03}.log"), 5, 1)));
        let (tree, overview) = overview_of(&files, &Show::default());
        let names = names(&overview, &tree);
        assert_eq!(names.len(), LEAST_ITEMS);
        assert!(
            names[LEAST_ITEMS - 2..]
                .iter()
                .all(|name| name.ends_with(".log"))
        );
    }

    #[test]
    fn paths_in_order() {
        let files = [
            r"C:\a",
            r"C:\b\a\z",
            r"C:\b\a.txt",
            r"C:\b\b",
            r"C:\ba\0",
            r"C:\c\d\e\f",
        ];
        let tree = tree(r"C:\", &files.map(|path| (path, 1, 1)));
        let mut nodes = vec![NodeId::ROOT];
        tree.for_each_below(NodeId::ROOT, |node| nodes.push(node));
        let path = |node| {
            let mut names: Vec<_> = tree.ancestors(node).map(|up| tree.name(up)).collect();
            names.reverse();
            names.push(tree.name(node));
            names
        };
        for a in &nodes {
            for b in &nodes {
                let expected = path(*a).cmp(&path(*b));
                assert_eq!(tree.compare_paths(*a, *b), expected, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_bucket() {
        let files = [
            ("s3://bucket/logs/2024/a.gz", 500, 1),
            ("s3://bucket/logs/2024/b.gz", 400, 1),
            ("s3://bucket/x.pdf", 100, 1),
        ];
        let tree = tree("s3://bucket/", &files);
        let overview = Overview::new(&tree, NodeId::ROOT, &Show::default());
        check(&tree, &overview);
        assert_eq!(overview.groups()[0].label, "logs/2024");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn any_disk_any_window(
            files in proptest::collection::vec(("([a-c]{1,2}\\\\){0,5}[a-c]{1,2}", 0u64..40, 0u64..5), 0..200),
            at_least in prop_oneof![Just(0u64), 0u64..1_000_000],
            w in 0.0f32..2000.0,
            h in 0.0f32..1200.0,
            scale in prop_oneof![Just(1.0f32), Just(1.25), Just(1.5), Just(2.0)],
            stretched in (0.3f32..3.0, 0.3f32..3.0),
        ) {
            // Sizes of all magnitudes, and names that are a folder and not also a file.
            let files: Vec<_> = files
                .iter()
                .map(|(path, power, day)| (format!(r"C:\{path}.txt"), 1 << (power % 38), *day))
                .collect();
            let show = Show { at_least, ..Show::default() };
            let (_, overview) = overview_of(&files, &show);
            let style = MapStyle { scale, ..MapStyle::default() };
            let area = Rect::new(3.0, 4.0, w.floor(), h.floor());
            let tiles = check_tiles(&overview, area, &style);

            // While the window is dragged: the same tiles in the same places, apart from each other, and exactly those
            // that were there when it comes back to where it began.
            prop_assert_eq!(&stretch(&tiles, area, area, &style), &tiles);
            let other = Rect::new(5.0, 6.0, (w * stretched.0).floor(), (h * stretched.1).floor());
            let moved = stretch(&tiles, area, other, &style);
            prop_assert_eq!(moved.len(), tiles.len());
            let pixel = 1.01 / scale;
            for (i, tile) in moved.iter().enumerate() {
                let r = tile.rect;
                prop_assert_eq!(Tile { rect: r, ..tiles[i] }, *tile);
                prop_assert!(r.x >= other.x - pixel && r.x + r.w <= other.x + other.w + pixel, "{:?}", r);
                prop_assert!(r.y >= other.y - pixel && r.y + r.h <= other.y + other.h + pixel, "{:?}", r);
                let shown = |tile: &&Tile| tile.kind != TileKind::Group;
                for other in moved[..i].iter().filter(shown).filter(|_| shown(&tile)) {
                    let o = other.rect;
                    let apart = r.x >= o.x + o.w - 0.01 || o.x >= r.x + r.w - 0.01
                        || r.y >= o.y + o.h - 0.01 || o.y >= r.y + r.h - 0.01;
                    prop_assert!(apart, "{:?} covers {:?}", r, o);
                }
            }
        }
    }
}
