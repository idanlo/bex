//! What the UI draws from.

use std::{fmt, ops::Range, sync::Arc, time::Duration};

use super::{
    entries::{Entries, Slot},
    view::{ViewOptions, starts_with},
};
use crate::{
    backend::Caps,
    entry::{Attrs, Entry, FileId, Kind, Time},
    error::Error,
    location::Location,
    name::NameRef,
    wtf8,
};

/// A folder at one moment: which items, in which order. Immutable, and shared as an `Arc`.
///
/// Everything a row needs is ready: reading a row neither sorts nor allocates. Texts for size and date depend on the
/// person's region and are made by the platform's `Format`; keep the ones for visible rows in a [`RowCache`].
///
/// A row number is only valid for the snapshot it came from. To remember an item, keep its [`Slot`].
pub struct Snapshot {
    pub(super) location: Location,
    pub(super) caps: Option<Caps>,
    pub(super) entries: Entries,
    pub(super) types: Arc<Vec<FileType>>,
    pub(super) order: Vec<Slot>,
    pub(super) folders: usize,
    pub(super) view: ViewOptions,
    pub(super) state: LoadState,
    pub(super) total: usize,
    pub(super) hidden: usize,
    pub(super) sequence: u64,
    pub(super) content: u64,
    pub(super) timing: Timing,
}

/// How far the listing is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Rows are still arriving.
    Loading,
    /// Everything is here. The folder is being read again to look for changes.
    Refreshing,
    /// Everything is here.
    Done,
    /// The person stopped it. The rows that had arrived are shown.
    Stopped,
    /// It failed. Rows that had arrived before are still there.
    Failed(Error),
}

/// What it took to get here. For the performance log and `bex-cli list --time`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// From opening the folder until the first batch arrived from the backend.
    pub first_batch: Option<Duration>,
    /// From opening the folder until the backend had delivered everything.
    pub listed: Option<Duration>,
    /// Time spent on taking in entries, making sort keys and sorting so far, on `bex-model`.
    pub sorting: Duration,
}

/// The type of an item, shared by all items with the same extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileType {
    /// The extension in lower case, without the dot. Empty for folders and for files without one.
    pub extension: Arc<str>,
    /// Whether this is a folder, a drive and so on.
    pub kind: Kind,
    /// The text for the Type column: "PDF File" until [`Dir::set_type_names`](super::Dir::set_type_names) gives the
    /// name Windows uses.
    pub name: Arc<str>,
}

/// One item, borrowed from a snapshot.
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    /// Its identity.
    pub slot: Slot,
    /// Its name.
    pub name: NameRef<'a>,
    /// File, folder and so on.
    pub kind: Kind,
    /// Attributes and what kind of link it is.
    pub attrs: Attrs,
    /// Bytes. `None` for a folder nobody has counted.
    pub size: Option<u64>,
    /// When it last changed.
    pub modified: Time,
    /// When it was created.
    pub created: Time,
    /// Identity on its volume, if known.
    pub id: Option<FileId>,
    /// Extension and the text for the Type column.
    pub file_type: &'a FileType,
    /// A small number that is the same for all items of this type while the folder is open. For icon lookups.
    pub type_index: usize,
}

impl Item<'_> {
    /// An owned copy, for file operations that outlive the snapshot.
    pub fn to_entry(&self) -> Entry {
        Entry {
            name: self.name.to_name(),
            kind: self.kind,
            size: self.size.unwrap_or(0),
            modified: self.modified,
            created: self.created,
            attrs: self.attrs,
            id: self.id,
        }
    }
}

impl Snapshot {
    /// The folder.
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// What can be done in this folder. `None` until its backend has answered; treat that as "nothing yet".
    pub fn caps(&self) -> Option<Caps> {
        self.caps
    }

    /// How far the listing is.
    pub fn state(&self) -> &LoadState {
        &self.state
    }

    /// The options this order was made with.
    pub fn view(&self) -> &ViewOptions {
        &self.view
    }

    /// Number of rows.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether there are no rows. Check [`state`](Self::state) before saying "This folder is empty".
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Number of items in the folder, shown or not.
    pub fn total(&self) -> usize {
        self.total
    }

    /// Number of items left out because they are hidden: "26 items, 2 hidden".
    pub fn hidden(&self) -> usize {
        self.hidden
    }

    /// Number of folders in front of the files. 0 when folders are not kept first.
    pub fn leading_folders(&self) -> usize {
        self.folders
    }

    /// Goes up with every snapshot of a folder.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Goes up when the data of an existing item changed: renamed, resized, another type name. Not when items are
    /// added, removed or put in another order. Tells caches that are keyed by slot when to start over.
    pub fn content_revision(&self) -> u64 {
        self.content
    }

    /// How long loading took.
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// The item in a row.
    pub fn row(&self, row: usize) -> Option<Item<'_>> {
        self.order.get(row).map(|&slot| self.build(slot))
    }

    /// The items in a range of rows. Rows past the end are left out.
    pub fn rows(&self, rows: Range<usize>) -> impl ExactSizeIterator<Item = Item<'_>> {
        let end = rows.end.min(self.order.len());
        self.order[rows.start.min(end)..end]
            .iter()
            .map(|&slot| self.build(slot))
    }

    /// The slot in a row.
    pub fn slot(&self, row: usize) -> Option<Slot> {
        self.order.get(row).copied()
    }

    /// The slots of all rows, from the top down.
    pub fn slots(&self) -> &[Slot] {
        &self.order
    }

    /// The row an item is in. `None` if it was removed or is not shown. Looks through all rows: about 50 microseconds
    /// for 100,000, so not for use once per row.
    pub fn row_of(&self, slot: Slot) -> Option<usize> {
        self.order.iter().position(|&s| s == slot)
    }

    /// An item, shown or not. `None` if it was removed.
    pub fn item(&self, slot: Slot) -> Option<Item<'_>> {
        (self.entries.contains(slot) && self.entries.is_live(slot)).then(|| self.build(slot))
    }

    /// Where an item is. `None` if it was removed, or if its place has no location: see [`Location::child`].
    pub fn location_of(&self, slot: Slot) -> Option<Location> {
        self.item(slot)
            .and_then(|item| self.location.child(item.name, item.kind))
    }

    /// The row with a certain name, for example the folder that "Up" came from. Exact name first, then ignoring case.
    pub fn find(&self, name: NameRef<'_>) -> Option<usize> {
        let row = |same: &dyn Fn(NameRef<'_>) -> bool| {
            self.order.iter().position(|&s| same(self.entries.name(s)))
        };
        row(&|n| n == name).or_else(|| row(&|n| n.eq_ignore_case(name)))
    }

    /// Type-ahead: the first row from `start` on, wrapping around, whose name starts with `typed`. Ignores case.
    pub fn find_prefix(&self, typed: &str, start: usize) -> Option<usize> {
        let typed = wtf8::folded(typed.as_bytes());
        if typed.is_empty() || self.order.is_empty() {
            return None;
        }
        let start = start % self.order.len();
        let (before, after) = self.order.split_at(start);
        let hit = |slots: &[Slot]| {
            slots
                .iter()
                .position(|&s| starts_with(self.entries.name(s), &typed))
        };
        hit(after).map(|row| row + start).or_else(|| hit(before))
    }

    /// Every type in the folder, in the order they appeared. The position is [`Item::type_index`].
    pub fn types(&self) -> &[FileType] {
        &self.types
    }

    /// Where to look for an item of an earlier snapshot of the same folder: the item itself if it is still shown,
    /// otherwise the next one that remains, otherwise the one before. `None` when nothing is left.
    ///
    /// This is how the scroll position, the focus and the row to select after a delete survive every change.
    pub fn follow(&self, earlier: &Snapshot, slot: Slot) -> Option<usize> {
        if let Some(row) = self.row_of(slot) {
            return Some(row);
        }
        let was = earlier.row_of(slot)?;
        let mut rows = vec![u32::MAX; self.entries.slots() as usize];
        for (row, slot) in self.order.iter().enumerate() {
            rows[slot.index()] = row as u32;
        }
        let here = |slot: &Slot| {
            rows.get(slot.index())
                .filter(|&&row| row != u32::MAX)
                .map(|&row| row as usize)
        };
        let (before, after) = earlier.order.split_at(was);
        after[1..]
            .iter()
            .find_map(here)
            .or_else(|| before.iter().rev().find_map(here))
    }

    fn build(&self, slot: Slot) -> Item<'_> {
        let e = &self.entries;
        let type_index = e.file_type(slot) as usize;
        Item {
            slot,
            name: e.name(slot),
            kind: e.kind(slot),
            attrs: e.attrs(slot),
            size: e.size(slot),
            modified: e.modified(slot),
            created: e.created(slot),
            id: e.id(slot),
            file_type: &self.types[type_index],
            type_index,
        }
    }
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Snapshot({}, #{}, {:?}, {} of {} items)",
            self.location,
            self.sequence,
            self.state,
            self.len(),
            self.total
        )
    }
}

/// The first visible row, remembered across changes.
///
/// Take one before showing a new snapshot, and scroll to [`row`](Self::row) after: the same file stays in the same
/// place on screen, whatever was added or removed above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    /// The item in the first visible row.
    pub slot: Slot,
    /// How far that row's top is above the top of the list, in pixels.
    pub offset: f32,
}

impl ScrollAnchor {
    /// Remembers the item in `first_row`. `None` if there is no such row.
    pub fn new(snapshot: &Snapshot, first_row: usize, offset: f32) -> Option<Self> {
        snapshot.slot(first_row).map(|slot| Self { slot, offset })
    }

    /// The row to scroll to in a newer snapshot. If the item is gone, the next one that remains takes its place, and
    /// this anchor then stands for that one.
    pub fn row(&mut self, earlier: &Snapshot, now: &Snapshot) -> Option<usize> {
        let row = now.follow(earlier, self.slot)?;
        self.slot = now.slot(row)?;
        Some(row)
    }
}

/// Whatever the UI prepares once per visible row: formatted size and date, shaped text, an icon.
///
/// Keeps at most `capacity` rows and forgets everything when the data of an item changed. Belongs to one list.
pub struct RowCache<T> {
    rows: std::collections::HashMap<Slot, T>,
    capacity: usize,
    revision: u64,
}

impl<T> RowCache<T> {
    /// An empty cache. A capacity of a few screens is enough: rows are cheap to prepare again.
    pub fn new(capacity: usize) -> Self {
        Self {
            rows: Default::default(),
            capacity: capacity.max(1),
            revision: 0,
        }
    }

    /// The prepared data for an item of `snapshot`, made with `make` if it isn't there.
    pub fn get(
        &mut self,
        snapshot: &Snapshot,
        item: Item<'_>,
        make: impl FnOnce(Item<'_>) -> T,
    ) -> &mut T {
        let full = self.rows.len() >= self.capacity && !self.rows.contains_key(&item.slot);
        if self.revision != snapshot.content_revision() || full {
            self.rows.clear();
            self.revision = snapshot.content_revision();
        }
        self.rows.entry(item.slot).or_insert_with(|| make(item))
    }

    /// Forgets everything: the folder, the region settings or the theme changed.
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}
