//! The part of a directory that runs on `bex-model`: takes in batches and changes, keeps the order, makes snapshots.
//!
//! Only this file knows how the order is kept up to date. It can be made faster without touching a caller.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use super::{
    Change,
    entries::{Entries, Slot},
    snapshot::{FileType, LoadState, Snapshot, Timing},
    view::{Matcher, SortBy, ViewOptions},
};
use crate::{
    backend::Caps,
    entry::{Entry, FileId, Kind},
    error::Result,
    location::Location,
    name::{Name, NameRef},
    sort::SortKeyer,
    wtf8,
};

/// Snapshots are published at most this often while a folder loads or changes (architecture.md, section 4).
pub(super) const PUBLISH_EVERY: Duration = Duration::from_millis(50);

/// What the model is told. In the order things happened.
pub(super) enum Message {
    Caps(Caps),
    /// A part of a listing. The number says which listing: leftovers of a cancelled one are dropped.
    Batch(u64, Vec<Entry>),
    /// The listing with this number starts. `refresh`: compare with what is there instead of adding to it.
    Started {
        listing: u64,
        refresh: bool,
    },
    Finished(u64, Result<()>),
    Changes(Vec<Change>),
    View(ViewOptions),
    TypeNames(Vec<(Arc<str>, Arc<str>)>),
    FolderSize(Slot, Option<u64>),
    Hold(Slot),
    Release,
}

/// When a snapshot with the news has to be out.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Urgency {
    /// Nothing changed.
    None,
    /// Within [`PUBLISH_EVERY`] of the last one.
    Soon,
    /// At once: the first rows, the end of the listing, or the answer to something the person did.
    Now,
}

/// Variable-length bytes per slot.
#[derive(Default)]
struct Arena {
    bytes: Vec<u8>,
    at: Vec<(u32, u32)>,
}

impl Arena {
    fn get(&self, slot: Slot) -> &[u8] {
        let (start, len) = self.at[slot.index()];
        &self.bytes[start as usize..start as usize + len as usize]
    }

    /// Writes the bytes for a slot. What was there before is left behind.
    fn set(&mut self, slot: Slot, write: impl FnOnce(&mut Vec<u8>)) {
        let start = self.bytes.len();
        write(&mut self.bytes);
        let span = (start as u32, (self.bytes.len() - start) as u32);
        if slot.index() == self.at.len() {
            self.at.push(span)
        } else {
            self.at[slot.index()] = span
        }
    }
}

pub(super) struct Model {
    location: Location,
    caps: Option<Caps>,
    keyer: Arc<dyn SortKeyer>,
    /// Names are unique in a folder. Not so in search results, where rows come from many folders.
    unique: bool,

    entries: Entries,
    keys: Arena,
    /// Every live item that has been sorted in, by name, whatever the view shows. Removed ones linger until the next
    /// [`settle`](Self::settle).
    by_name: Vec<Slot>,
    /// Items that are not in `by_name` yet.
    pending: Vec<Slot>,
    any_removed: bool,
    live: usize,

    types: Arc<Vec<FileType>>,
    type_of_extension: HashMap<Vec<u8>, u32>,
    type_of_kind: HashMap<Kind, u32>,
    /// Order of the types by their text. Empty: has to be worked out again.
    type_ranks: Vec<u32>,

    view: ViewOptions,
    matcher: Option<Matcher>,
    /// Names in lower case, made when the first filter is set.
    folded: Option<Arena>,

    /// Items that keep their place when renamed, each with the name it was sorted by if that has changed.
    held: Vec<(Slot, Option<Name>)>,

    listing: u64,
    refresh: Option<Vec<Entry>>,
    state: LoadState,
    /// Changes that arrived during a listing. The listing may or may not have seen them, so they are applied after it.
    deferred: Vec<Change>,

    opened: Instant,
    timing: Timing,
    sequence: u64,
    content: u64,
    pub(super) unpublished: bool,
    pub(super) last_publish: Option<Instant>,
}

impl Model {
    pub fn new(
        location: Location,
        keyer: Arc<dyn SortKeyer>,
        view: ViewOptions,
        unique: bool,
    ) -> Self {
        Self {
            location,
            caps: None,
            keyer,
            unique,
            entries: Entries::default(),
            keys: Arena::default(),
            by_name: Vec::new(),
            pending: Vec::new(),
            any_removed: false,
            live: 0,
            types: Arc::default(),
            type_of_extension: HashMap::new(),
            type_of_kind: HashMap::new(),
            type_ranks: Vec::new(),
            matcher: Matcher::new(&view.filter),
            view,
            folded: None,
            held: Vec::new(),
            listing: 0,
            refresh: None,
            state: LoadState::Loading,
            deferred: Vec::new(),
            opened: Instant::now(),
            timing: Timing::default(),
            sequence: 0,
            content: 0,
            unpublished: false,
            last_publish: None,
        }
    }

    /// Takes in one message.
    pub fn handle(&mut self, message: Message) -> Urgency {
        let urgency = match message {
            Message::Caps(caps) => {
                let news = self.caps != Some(caps);
                self.caps = Some(caps);
                if news { Urgency::Soon } else { Urgency::None }
            }
            Message::Started { listing, refresh } => {
                // With nothing on screen yet there is nothing to compare with, and the first rows should show at once.
                let refresh =
                    refresh && (self.live > 0 || !matches!(self.state, LoadState::Loading));
                self.listing = listing;
                self.refresh = refresh.then(Vec::new);
                self.state = if refresh {
                    LoadState::Refreshing
                } else {
                    LoadState::Loading
                };
                Urgency::Soon
            }
            // Also what a stopped listing still had on its way.
            Message::Batch(listing, _) | Message::Finished(listing, _)
                if listing != self.listing || !self.is_listing() =>
            {
                Urgency::None
            }
            Message::Batch(_, batch) => {
                if let Some(all) = &mut self.refresh {
                    all.extend(batch);
                    return Urgency::None;
                }
                self.timing
                    .first_batch
                    .get_or_insert_with(|| self.opened.elapsed());
                let first = self.live == 0 && !batch.is_empty();
                let start = Instant::now();
                for entry in &batch {
                    self.add(entry);
                }
                self.timing.sorting += start.elapsed();
                if first { Urgency::Now } else { Urgency::Soon }
            }
            Message::Finished(_, result) => {
                self.finish(result);
                Urgency::Now
            }
            Message::Changes(changes) if self.is_listing() => {
                self.deferred.extend(changes);
                Urgency::None
            }
            Message::Changes(changes) => {
                changes.into_iter().for_each(|change| self.change(change));
                Urgency::Soon
            }
            Message::View(view) => {
                if view == self.view {
                    return Urgency::None;
                }
                if view.sort != self.view.sort {
                    self.release();
                }
                if view.filter != self.view.filter {
                    self.matcher = Matcher::new(&view.filter);
                }
                self.view = view;
                Urgency::Now
            }
            Message::TypeNames(names) => self.set_type_names(names),
            Message::FolderSize(slot, size) => {
                if !self.entries.contains(slot)
                    || !self.entries.kind(slot).is_container()
                    || self.entries.size(slot) == size
                {
                    return Urgency::None;
                }
                self.entries.set_folder_size(slot, size);
                self.content += 1;
                Urgency::Soon
            }
            Message::Hold(slot) => {
                if self.entries.contains(slot) && !self.held.iter().any(|(held, _)| *held == slot) {
                    self.held.push((slot, None));
                }
                Urgency::None
            }
            Message::Release => {
                if self.release() {
                    Urgency::Now
                } else {
                    Urgency::None
                }
            }
        };
        self.unpublished |= urgency != Urgency::None;
        urgency
    }

    fn is_listing(&self) -> bool {
        matches!(self.state, LoadState::Loading | LoadState::Refreshing)
    }

    fn finish(&mut self, result: Result<()>) {
        let refreshed = self.refresh.take();
        if refreshed.is_none() {
            self.timing
                .listed
                .get_or_insert_with(|| self.opened.elapsed());
        }
        self.state = match result {
            Ok(()) => {
                match refreshed {
                    Some(entries) => self.compare(entries),
                    None if self.unique => self.drop_doubles(),
                    None => {}
                }
                LoadState::Done
            }
            Err(e) if e.is_cancelled() => LoadState::Stopped,
            Err(e) => LoadState::Failed(e),
        };
        for change in std::mem::take(&mut self.deferred) {
            self.change(change);
        }
    }

    // --- Items -------------------------------------------------------------------------------------------------

    fn add(&mut self, entry: &Entry) {
        let file_type = self.type_index(entry);
        let Some(slot) = self.entries.push(entry, file_type) else {
            return;
        };
        self.write_name_data(slot);
        self.pending.push(slot);
        self.live += 1;
    }

    /// Sort key and folded name, from the current name.
    fn write_name_data(&mut self, slot: Slot) {
        let name = self.entries.name(slot);
        self.keys.set(slot, |out| self.keyer.push_key(name, out));
        if let Some(folded) = &mut self.folded {
            folded.set(slot, |out| wtf8::push_folded(name.as_bytes(), out));
        }
    }

    fn change(&mut self, change: Change) {
        match change {
            Change::Added(entry) | Change::Modified(entry) => self.put(&entry),
            Change::Removed(name) => {
                while let Some(slot) = self.find(name.as_ref(), None) {
                    self.remove(slot);
                }
            }
            Change::Renamed { from, to } => match self.find(from.as_ref(), None) {
                Some(slot) => self.rename(slot, &to),
                None => self.put(&to),
            },
        }
    }

    /// Adds an item, or updates the one with its name.
    fn put(&mut self, entry: &Entry) {
        let same_kind = self.find(entry.name.as_ref(), Some(entry.kind.is_container()));
        // A file that was replaced by a folder of that name. In S3 both can exist, but S3 reports no changes.
        match same_kind.or_else(|| self.find(entry.name.as_ref(), None)) {
            Some(slot) => self.update(slot, entry),
            None => self.add(entry),
        }
    }

    fn update(&mut self, slot: Slot, entry: &Entry) {
        if !self.entries.same_as(slot, entry) {
            let file_type = self.type_index(entry);
            self.entries.update(slot, entry, file_type);
            self.content += 1;
        }
    }

    fn rename(&mut self, slot: Slot, to: &Entry) {
        // The new name can belong to a file that this one replaced.
        if let Some(other) = self.find(to.name.as_ref(), Some(to.kind.is_container()))
            && other != slot
        {
            self.remove(other);
        }
        if self.entries.name(slot) == to.name.as_ref() {
            return self.update(slot, to);
        }
        let old = self.sorted_name(slot).to_name();
        if let Some((_, was)) = self.held.iter_mut().find(|(held, _)| *held == slot) {
            // Keeps its place: the old name and key stay in charge of the order until `release`.
            *was = Some(old);
            self.update(slot, to);
            if let Some(folded) = &mut self.folded {
                folded.set(slot, |out| wtf8::push_folded(to.name.as_bytes(), out));
            }
            return;
        }
        self.take_out(slot);
        self.update(slot, to);
        self.write_name_data(slot);
        self.pending.push(slot);
    }

    fn remove(&mut self, slot: Slot) {
        if let Some(at) = self.held.iter().position(|(held, _)| *held == slot) {
            self.take_out(slot); // while the name it is sorted by is still known
            self.held.swap_remove(at);
        }
        self.entries.remove(slot);
        self.live -= 1;
        self.any_removed = true;
    }

    /// Takes a live item out of the order, because its key is about to change.
    fn take_out(&mut self, slot: Slot) {
        if let Some(at) = self.pending.iter().position(|&s| s == slot) {
            self.pending.swap_remove(at);
        } else if let Some(at) = self.position(slot) {
            self.by_name.remove(at);
        }
    }

    /// Lets held items move to where their names belong. Whether any did.
    fn release(&mut self) -> bool {
        let mut moved = false;
        while let Some(at) = self.held.iter().position(|(_, was)| was.is_some()) {
            let slot = self.held[at].0;
            self.take_out(slot); // while the name it is sorted by is still known
            self.held.swap_remove(at);
            self.write_name_data(slot);
            self.pending.push(slot);
            moved = true;
        }
        self.held.clear();
        moved
    }

    /// The live item with exactly this name now, and of this kind if one is given.
    fn find(&self, name: NameRef<'_>, container: Option<bool>) -> Option<Slot> {
        let fits = |slot: Slot| {
            self.entries.is_live(slot)
                && self.entries.name(slot) == name
                && container.is_none_or(|c| self.entries.kind(slot).is_container() == c)
        };
        let mut key = Vec::new();
        self.keyer.push_key(name, &mut key);
        let from = self
            .by_name
            .partition_point(|&s| (self.keys.get(s), self.sorted_name(s)) < (&key, name));
        let sorted = self.by_name[from..]
            .iter()
            .take_while(|&&s| self.sorted_name(s) == name)
            .copied()
            .find(|&s| fits(s));
        sorted
            .or_else(|| self.held.iter().map(|(s, _)| *s).find(|&s| fits(s)))
            .or_else(|| self.pending.iter().copied().find(|&s| fits(s)))
    }

    /// Where an item is in `by_name`.
    fn position(&self, slot: Slot) -> Option<usize> {
        let at = self
            .by_name
            .partition_point(|&s| self.compare_names(s, slot) == Ordering::Less);
        if self.by_name.get(at) == Some(&slot) {
            return Some(at);
        }
        // Only when a file turned into a folder of the same name, which moves it among its equals.
        self.by_name.iter().position(|&s| s == slot)
    }

    /// The name that decides an item's place: not the current one while the item is held.
    fn sorted_name(&self, slot: Slot) -> NameRef<'_> {
        let held = self
            .held
            .iter()
            .find(|(held, _)| *held == slot)
            .and_then(|(_, was)| was.as_ref());
        held.map_or_else(|| self.entries.name(slot), Name::as_ref)
    }

    // --- Listing again -----------------------------------------------------------------------------------------

    /// Brings the model in line with a complete new listing. Items that are still there keep their slots, also when
    /// they were renamed and the file system has ids.
    fn compare(&mut self, mut now: Vec<Entry>) {
        self.release();
        let mut old: Vec<Slot> = (0..self.entries.slots())
            .map(Slot)
            .filter(|&s| self.entries.is_live(s))
            .collect();
        let old_key = |s: Slot| (self.entries.name(s), self.entries.kind(s).is_container());
        old.sort_unstable_by(|&a, &b| old_key(a).cmp(&old_key(b)));
        now.sort_unstable_by(|a, b| {
            (&a.name, a.kind.is_container()).cmp(&(&b.name, b.kind.is_container()))
        });
        now.dedup_by(|a, b| a.name == b.name && a.kind.is_container() == b.kind.is_container());

        let mut gone = Vec::new();
        let mut added = Vec::new();
        let mut old = old.into_iter().peekable();
        for entry in &now {
            let key = (entry.name.as_ref(), entry.kind.is_container());
            while let Some(slot) =
                old.next_if(|&s| (self.entries.name(s), self.entries.kind(s).is_container()) < key)
            {
                gone.push(slot);
            }
            match old
                .next_if(|&s| (self.entries.name(s), self.entries.kind(s).is_container()) == key)
            {
                Some(slot) => self.update(slot, entry),
                None => added.push(entry),
            }
        }
        gone.extend(old);

        let mut by_id: HashMap<FileId, Slot> = gone
            .iter()
            .filter_map(|&s| Some((self.entries.id(s)?, s)))
            .collect();
        let mut renamed = HashSet::new();
        for entry in added {
            let same = entry.id.and_then(|id| by_id.remove(&id));
            match same.filter(|&s| self.entries.kind(s) == entry.kind) {
                Some(slot) => {
                    renamed.insert(slot);
                    self.rename(slot, entry);
                }
                None => self.add(entry),
            }
        }
        gone.into_iter()
            .filter(|slot| !renamed.contains(slot))
            .for_each(|slot| self.remove(slot));
    }

    /// A folder that changes while it is read can give the same name twice. Keeps the later one: it is newer.
    fn drop_doubles(&mut self) {
        self.settle();
        let same = |a: Slot, b: Slot| {
            self.entries.name(a) == self.entries.name(b)
                && self.entries.kind(a).is_container() == self.entries.kind(b).is_container()
        };
        let doubles: Vec<Slot> = self
            .by_name
            .windows(2)
            .filter(|w| same(w[0], w[1]))
            .map(|w| w[0].min(w[1]))
            .collect();
        doubles.into_iter().for_each(|slot| self.remove(slot));
    }

    // --- Types -------------------------------------------------------------------------------------------------

    fn type_index(&mut self, entry: &Entry) -> u32 {
        if entry.kind.is_container() {
            if let Some(&index) = self.type_of_kind.get(&entry.kind) {
                return index;
            }
            let index = self.new_type("", entry.kind);
            self.type_of_kind.insert(entry.kind, index);
            return index;
        }
        let extension = wtf8::folded(entry.name.as_ref().extension());
        if let Some(&index) = self.type_of_extension.get(&extension) {
            return index;
        }
        let index = self.new_type(&wtf8::to_lossy(&extension), entry.kind);
        self.type_of_extension.insert(extension, index);
        index
    }

    fn new_type(&mut self, extension: &str, kind: Kind) -> u32 {
        let name = match kind {
            Kind::File if extension.is_empty() => "File".into(),
            Kind::File => format!("{} File", extension.to_uppercase()),
            Kind::Folder => "File folder".into(),
            Kind::Drive => "Drive".into(),
            Kind::Share => "Share".into(),
            Kind::Bucket => "Bucket".into(),
        };
        self.type_ranks.clear();
        let types = Arc::make_mut(&mut self.types);
        types.push(FileType {
            extension: extension.into(),
            kind,
            name: name.into(),
        });
        types.len() as u32 - 1
    }

    fn set_type_names(&mut self, names: Vec<(Arc<str>, Arc<str>)>) -> Urgency {
        let mut news = false;
        for (extension, name) in names {
            let Some(at) = self
                .types
                .iter()
                .position(|t| t.kind == Kind::File && t.extension == extension)
            else {
                continue;
            };
            if self.types[at].name != name {
                Arc::make_mut(&mut self.types)[at].name = name;
                news = true;
            }
        }
        if !news {
            return Urgency::None;
        }
        self.type_ranks.clear();
        self.content += 1;
        Urgency::Soon
    }

    /// Position of each type when sorted by its text. Types with the same text share one.
    fn rank_types(&mut self) {
        if self.type_ranks.len() == self.types.len() {
            return;
        }
        let key = |t: &FileType| {
            let mut key = Vec::new();
            self.keyer.push_key(NameRef::new(&t.name), &mut key);
            key
        };
        let mut sorted: Vec<(Vec<u8>, usize)> = self.types.iter().map(key).zip(0..).collect();
        sorted.sort();
        self.type_ranks = vec![0; sorted.len()];
        let mut rank = 0;
        for at in 0..sorted.len() {
            rank += (at > 0 && sorted[at].0 != sorted[at - 1].0) as u32;
            self.type_ranks[sorted[at].1] = rank;
        }
    }

    // --- Order -------------------------------------------------------------------------------------------------

    /// Name order: the key, then the raw name for names that differ only in case, then folders, then arrival.
    fn compare_names(&self, a: Slot, b: Slot) -> Ordering {
        self.keys.get(a).cmp(self.keys.get(b)).then_with(|| {
            let key = |s: Slot| (self.sorted_name(s), !self.entries.kind(s).is_container(), s);
            key(a).cmp(&key(b))
        })
    }

    /// Brings `by_name` up to date: drops removed items and merges in the pending ones.
    fn settle(&mut self) {
        if std::mem::take(&mut self.any_removed) {
            self.by_name.retain(|&s| self.entries.is_live(s));
            self.pending.retain(|&s| self.entries.is_live(s));
        }
        if self.pending.is_empty() {
            return;
        }
        let start = Instant::now();
        let pending = std::mem::take(&mut self.pending);
        let new = self.sort(pending);
        // A listing often arrives nearly in order, so most batches belong at the end.
        let mut merged = Vec::with_capacity(self.by_name.len() + new.len());
        let mut rest = &self.by_name[..];
        for slot in new {
            let last_is_less = rest
                .last()
                .is_none_or(|&last| self.compare_names(last, slot) == Ordering::Less);
            let before = if last_is_less {
                rest.len()
            } else {
                rest.partition_point(|&s| self.compare_names(s, slot) == Ordering::Less)
            };
            merged.extend_from_slice(&rest[..before]);
            merged.push(slot);
            rest = &rest[before..];
        }
        merged.extend_from_slice(rest);
        self.by_name = merged;
        self.timing.sorting += start.elapsed();
    }

    /// Sorts by name. Compares eight bytes of each key first, and the rest only when those are equal.
    fn sort(&self, slots: Vec<Slot>) -> Vec<Slot> {
        // What all keys start with says nothing: `IMG_2024…` would make every pair a tie.
        let Some(&first) = slots.first() else {
            return slots;
        };
        let first = self.keys.get(first);
        let mut skip = first.len();
        for &slot in &slots {
            let key = self.keys.get(slot);
            skip = first[..skip]
                .iter()
                .zip(key)
                .take_while(|(a, b)| a == b)
                .count();
            if skip == 0 {
                break;
            }
        }
        let prefix = |slot: Slot| {
            let key = &self.keys.get(slot)[skip..];
            let mut eight = [0; 8];
            let len = key.len().min(8);
            eight[..len].copy_from_slice(&key[..len]);
            u64::from_be_bytes(eight)
        };
        let mut pairs: Vec<(u64, Slot)> =
            slots.into_iter().map(|slot| (prefix(slot), slot)).collect();
        pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| self.compare_names(a.1, b.1)));
        pairs.into_iter().map(|(_, slot)| slot).collect()
    }

    /// Whether the filter lets an item through.
    fn matches(&self, slot: Slot) -> bool {
        match (&self.matcher, &self.folded) {
            (Some(matcher), Some(folded)) => matcher.matches(folded.get(slot)),
            _ => true,
        }
    }

    /// The rows to show, and how many of them are leading folders.
    fn build_order(&mut self) -> (Vec<Slot>, usize) {
        let start = Instant::now();
        let sort = self.view.sort;
        let e = &self.entries;
        let shown = self
            .by_name
            .iter()
            .copied()
            .filter(|&s| !self.view.hides(e.attrs(s)) && self.matches(s));
        let mut order: Vec<Slot> = if sort.by == SortBy::Name {
            shown.collect()
        } else {
            // Position in name order settles equal values without looking at a name again.
            let value = |s: Slot| match sort.by {
                SortBy::Modified => (false, e.modified(s).filetime() as u64),
                SortBy::Created => (false, e.created(s).filetime() as u64),
                SortBy::Size => (e.size(s).is_none(), e.size(s).unwrap_or(0)),
                SortBy::Type => (false, self.type_ranks[e.file_type(s) as usize] as u64),
                SortBy::Name => (false, 0),
            };
            let mut keyed: Vec<(bool, u64, u32, Slot)> = shown
                .zip(0..)
                .map(|(s, rank)| {
                    let (unknown, value) = value(s);
                    (
                        unknown,
                        if sort.descending { !value } else { value },
                        rank,
                        s,
                    )
                })
                .collect();
            keyed.sort_unstable();
            keyed.into_iter().map(|(.., slot)| slot).collect()
        };
        if sort.by == SortBy::Name && sort.descending {
            order.reverse();
        }
        let mut folders = 0;
        if sort.folders_first {
            let (mut first, files): (Vec<_>, Vec<_>) =
                order.into_iter().partition(|&s| e.kind(s).is_container());
            folders = first.len();
            first.extend(files);
            order = first;
        }
        self.timing.sorting += start.elapsed();
        (order, folders)
    }

    /// The state of things now, for the UI.
    pub fn snapshot(&mut self) -> Snapshot {
        self.settle();
        if self.view.sort.by == SortBy::Type {
            self.rank_types();
        }
        if self.matcher.is_some() && self.folded.is_none() {
            let mut folded = Arena::default();
            for slot in (0..self.entries.slots()).map(Slot) {
                folded.set(slot, |out| {
                    wtf8::push_folded(self.entries.name(slot).as_bytes(), out)
                });
            }
            self.folded = Some(folded);
        }
        let (order, folders) = self.build_order();
        let hidden = self
            .by_name
            .iter()
            .filter(|&&s| self.view.hides(self.entries.attrs(s)))
            .count();
        self.sequence += 1;
        self.unpublished = false;
        self.last_publish = Some(Instant::now());
        Snapshot {
            location: self.location.clone(),
            caps: self.caps,
            entries: self.entries.clone(),
            types: self.types.clone(),
            order,
            folders,
            view: self.view.clone(),
            state: self.state.clone(),
            total: self.live,
            hidden,
            sequence: self.sequence,
            content: self.content,
            timing: self.timing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dir::{Selection, Sort},
        entry::{Attrs, Time},
        error::Error,
        sort::NaturalKeyer,
    };
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    fn model(view: ViewOptions) -> Model {
        let mut model = Model::new(
            Location::parse(r"C:\x").unwrap(),
            Arc::new(NaturalKeyer),
            view,
            true,
        );
        model.handle(Message::Started {
            listing: 1,
            refresh: false,
        });
        model
    }

    fn names(snapshot: &Snapshot) -> Vec<String> {
        snapshot
            .rows(0..usize::MAX)
            .map(|r| r.name.display().into_owned())
            .collect()
    }

    fn view(by: SortBy) -> ViewOptions {
        ViewOptions {
            sort: Sort::new(by),
            ..Default::default()
        }
    }

    fn filled(items: Vec<Entry>, view: ViewOptions) -> Model {
        let mut model = model(view);
        model.handle(Message::Batch(1, items));
        model.handle(Message::Finished(1, Ok(())));
        model
    }

    #[test]
    fn orders() {
        let at = |mut e: Entry, t: i64| {
            e.modified = Time::from_filetime(t);
            e
        };
        let items = || {
            vec![
                at(Entry::file("b10.txt", 5), 30),
                at(Entry::file("b2.txt", 900), 10),
                at(Entry::folder("z folder"), 20),
                at(Entry::file("a.zip", 5), 40),
                at(Entry::folder("a folder"), 50),
            ]
        };
        let sorted = |sort: Sort| {
            names(
                &filled(
                    items(),
                    ViewOptions {
                        sort,
                        ..Default::default()
                    },
                )
                .snapshot(),
            )
        };
        assert_eq!(
            sorted(Sort::new(SortBy::Name)),
            ["a folder", "z folder", "a.zip", "b2.txt", "b10.txt"]
        );
        assert_eq!(
            sorted(Sort::new(SortBy::Name).reversed()),
            ["z folder", "a folder", "b10.txt", "b2.txt", "a.zip"]
        );
        // Dates mix folders and files, newest first.
        assert_eq!(
            sorted(Sort::new(SortBy::Modified)),
            ["a folder", "a.zip", "b10.txt", "z folder", "b2.txt"]
        );
        // Equal sizes stay in name order in both directions, and uncounted folders come last.
        assert_eq!(
            sorted(Sort::new(SortBy::Size)),
            ["b2.txt", "a.zip", "b10.txt", "a folder", "z folder"]
        );
        assert_eq!(
            sorted(Sort::new(SortBy::Size).reversed()),
            ["a.zip", "b10.txt", "b2.txt", "a folder", "z folder"]
        );
        assert_eq!(
            sorted(Sort::new(SortBy::Type)),
            ["a folder", "z folder", "b2.txt", "b10.txt", "a.zip"]
        );
    }

    #[test]
    fn type_names_decide_the_type_order() {
        let mut model = filled(
            vec![
                Entry::file("a.zip", 1),
                Entry::file("b.txt", 1),
                Entry::file("c", 1),
            ],
            view(SortBy::Type),
        );
        assert_eq!(names(&model.snapshot()), ["c", "b.txt", "a.zip"]);
        model.handle(Message::TypeNames(vec![
            ("zip".into(), "Compressed folder".into()),
            ("nope".into(), "x".into()),
        ]));
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot), ["a.zip", "c", "b.txt"]);
        assert_eq!(
            &*snapshot.row(0).unwrap().file_type.name,
            "Compressed folder"
        );
        assert_eq!(&*snapshot.row(2).unwrap().file_type.extension, "txt");
    }

    #[test]
    fn hidden_and_filtered() {
        let hidden = |name: &str, attrs| Entry {
            attrs,
            ..Entry::file(name, 1)
        };
        let items = vec![
            Entry::file("Report 1.pdf", 1),
            hidden("report hidden.pdf", Attrs::HIDDEN),
            hidden("desktop.ini", Attrs::HIDDEN | Attrs::SYSTEM),
            Entry::file("other.txt", 1),
        ];
        let mut model = filled(items, ViewOptions::default());
        let snapshot = model.snapshot();
        assert_eq!(
            (snapshot.len(), snapshot.hidden(), snapshot.total()),
            (2, 2, 4)
        );
        model.handle(Message::View(ViewOptions {
            filter: "report".into(),
            ..Default::default()
        }));
        assert_eq!(names(&model.snapshot()), ["Report 1.pdf"]);
        model.handle(Message::View(ViewOptions {
            filter: "report".into(),
            show_hidden: true,
            ..Default::default()
        }));
        let snapshot = model.snapshot();
        assert_eq!(
            (names(&snapshot), snapshot.hidden()),
            (vec!["Report 1.pdf".into(), "report hidden.pdf".into()], 1)
        );
        // An item that arrives while a filter is set is matched too, and so is a renamed one.
        model.handle(Message::Changes(vec![
            Change::Added(Entry::file("late REPORT", 1)),
            Change::Renamed {
                from: "other.txt".into(),
                to: Entry::file("report 0.txt", 1),
            },
        ]));
        assert_eq!(
            names(&model.snapshot()),
            [
                "late REPORT",
                "report 0.txt",
                "Report 1.pdf",
                "report hidden.pdf"
            ]
        );
    }

    #[test]
    fn changes_during_a_listing_wait_for_its_end() {
        let mut model = model(ViewOptions::default());
        model.handle(Message::Batch(
            1,
            vec![Entry::file("a", 1), Entry::file("gone", 1)],
        ));
        model.handle(Message::Changes(vec![
            Change::Added(Entry::file("b", 2)),
            Change::Removed("gone".into()),
            Change::Removed("never listed".into()),
        ]));
        assert_eq!(names(&model.snapshot()), ["a", "gone"]);
        // The listing sees the new file as well. It must not show twice.
        model.handle(Message::Batch(
            1,
            vec![Entry::file("b", 1), Entry::file("a", 7)],
        ));
        model.handle(Message::Finished(1, Ok(())));
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot), ["a", "b"]);
        assert_eq!(
            snapshot
                .rows(0..2)
                .map(|r| r.size.unwrap())
                .collect::<Vec<_>>(),
            [7, 2],
            "the later news wins"
        );
    }

    #[test]
    fn a_held_item_keeps_its_place_until_released() {
        let mut model = filled(
            ["a", "b", "c", "d"].map(|n| Entry::file(n, 1)).into(),
            ViewOptions::default(),
        );
        let slot = model.snapshot().slot(1).unwrap();
        model.handle(Message::Hold(slot));
        let rename = |from: &str, to: &str| {
            Message::Changes(vec![Change::Renamed {
                from: from.into(),
                to: Entry::file(to, 1),
            }])
        };
        model.handle(rename("b", "z"));
        model.handle(rename("z", "zz")); // found by its current name
        assert_eq!(names(&model.snapshot()), ["a", "zz", "c", "d"]);
        model.handle(Message::Changes(vec![
            Change::Added(Entry::file("b", 9)),
            Change::Removed("d".into()),
        ]));
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot).len(), 4);
        assert_eq!(snapshot.row_of(slot).map(|r| r == 1 || r == 2), Some(true));
        model.handle(Message::Release);
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot), ["a", "b", "c", "zz"]);
        assert_eq!(snapshot.row_of(slot), Some(3));
    }

    #[test]
    fn refreshing_keeps_slots_through_renames() {
        let with_id = |name: &str, id: u128| Entry {
            id: Some(FileId::new(id)),
            ..Entry::file(name, 1)
        };
        let mut model = filled(
            vec![
                with_id("a", 1),
                with_id("b", 2),
                with_id("c", 3),
                with_id("d", 4),
            ],
            ViewOptions::default(),
        );
        let before = model.snapshot();
        let mut selection = Selection::new();
        selection.select(&before, 1);
        selection.add_range_to(&before, 2);

        model.handle(Message::Started {
            listing: 2,
            refresh: true,
        });
        assert_eq!(model.snapshot().state(), &LoadState::Refreshing);
        model.handle(Message::Batch(
            1,
            vec![Entry::file("late batch of the old listing", 1)],
        ));
        model.handle(Message::Batch(
            2,
            vec![
                with_id("z", 2),
                with_id("a", 1),
                with_id("d", 5),
                with_id("new", 6),
            ],
        ));
        model.handle(Message::Finished(2, Ok(())));
        let after = model.snapshot();
        assert_eq!(names(&after), ["a", "d", "new", "z"]);
        selection.follow(&before, &after);
        let selected: Vec<_> = selection
            .selected_rows(&after)
            .map(|i| i.name.display().into_owned())
            .collect();
        assert_eq!(selected, ["z"], "b was renamed to z, c is gone");
        assert_eq!(
            after
                .item(selection.focus().unwrap())
                .unwrap()
                .name
                .display(),
            "d",
            "the next one that remained"
        );
    }

    #[test]
    fn a_failed_listing_keeps_what_it_had() {
        let mut model = model(ViewOptions::default());
        model.handle(Message::Batch(1, vec![Entry::file("a", 1)]));
        model.handle(Message::Finished(1, Err(Error::from_windows(64))));
        let snapshot = model.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert!(matches!(snapshot.state(), LoadState::Failed(e) if e.code() == Some(64)));
        model.handle(Message::Started {
            listing: 2,
            refresh: true,
        });
        model.handle(Message::Finished(2, Err(Error::cancelled())));
        assert_eq!(
            (model.snapshot().state(), model.snapshot().len()),
            (&LoadState::Stopped, 1)
        );
    }

    // --- The property from engines.md: any mix of batches and changes gives the order of sorting from scratch. ---

    /// Names that start with a capital are folders, so that a name says what kind of item it is.
    fn item(name: &str, size: u64, modified: i64, attrs: u32) -> Entry {
        let folder = name.starts_with(|c: char| c.is_ascii_uppercase());
        let (kind, size) = if folder {
            (Kind::Folder, 0)
        } else {
            (Kind::File, size)
        };
        let attrs = Attrs::from_windows(attrs & 6, 0);
        Entry {
            size,
            modified: Time::from_filetime(modified),
            attrs,
            ..Entry::new(name, kind)
        }
    }

    fn entry() -> impl Strategy<Value = Entry> {
        ("[abAB_é][0-9.b ]{0,3}", 0u64..4, 0i64..4, 0u32..8)
            .prop_map(|(n, s, m, a)| item(&n, s, m, a))
    }

    #[derive(Clone, Debug)]
    enum Step {
        Batch(Vec<Entry>),
        Finish,
        Add(Entry),
        Remove(usize),
        Rename(usize, Entry),
        /// Everything but every fifth item from `drop` on is still there, and `add` is new.
        Refresh {
            drop: usize,
            add: Vec<Entry>,
        },
        View(ViewOptions),
        Hold(usize),
        Release,
        FolderSize(usize, u64),
        Publish,
    }

    fn step() -> impl Strategy<Value = Step> {
        let some = || proptest::collection::vec(entry(), 0..12);
        prop_oneof![
            4 => some().prop_map(Step::Batch),
            1 => Just(Step::Finish),
            3 => entry().prop_map(Step::Add),
            3 => any::<usize>().prop_map(Step::Remove),
            4 => (any::<usize>(), entry()).prop_map(|(i, e)| Step::Rename(i, e)),
            1 => (0usize..5, some()).prop_map(|(drop, add)| Step::Refresh { drop, add }),
            2 => options().prop_map(Step::View),
            2 => any::<usize>().prop_map(Step::Hold),
            1 => Just(Step::Release),
            1 => (any::<usize>(), 0u64..5).prop_map(|(i, s)| Step::FolderSize(i, s)),
            3 => Just(Step::Publish),
        ]
    }

    fn options() -> impl Strategy<Value = ViewOptions> {
        let by = prop_oneof![
            Just(SortBy::Name),
            Just(SortBy::Modified),
            Just(SortBy::Size),
            Just(SortBy::Type)
        ];
        let filter = prop_oneof![3 => Just(""), 1 => Just("a"), 1 => Just("b 1"), 1 => Just("*b")];
        (by, any::<[bool; 4]>(), filter).prop_map(
            |(by, [descending, folders_first, hidden, protected], filter)| ViewOptions {
                sort: Sort {
                    by,
                    descending,
                    folders_first,
                },
                filter: filter.into(),
                show_hidden: hidden,
                show_protected: protected,
            },
        )
    }

    /// The simplest thing that can be right: what is in the folder, sorted from scratch every time. Sizes are apart
    /// because a folder has none until it is counted.
    #[derive(Default)]
    struct Folder(BTreeMap<Name, (Entry, Option<u64>)>);

    impl Folder {
        fn put(&mut self, entry: Entry) {
            let counted = self.0.get(&entry.name).and_then(|(_, size)| *size);
            let size = if entry.kind.is_container() {
                counted
            } else {
                Some(entry.size)
            };
            self.0.insert(entry.name.clone(), (entry, size));
        }

        fn apply(&mut self, change: Change) {
            match change {
                Change::Added(e) | Change::Modified(e) => self.put(e),
                Change::Removed(name) => _ = self.0.remove(&name),
                Change::Renamed { from, to } => {
                    if let Some((_, counted)) = self.0.remove(&from) {
                        let size = if to.kind.is_container() {
                            counted
                        } else {
                            Some(to.size)
                        };
                        self.0.insert(to.name.clone(), (to, size));
                    } else {
                        self.put(to);
                    }
                }
            }
        }

        fn pick(&self, at: usize) -> Option<Name> {
            self.0.keys().nth(at.checked_rem(self.0.len())?).cloned()
        }

        fn rows(&self, view: &ViewOptions) -> Vec<String> {
            let key = |name: &str| {
                let mut key = Vec::new();
                NaturalKeyer.push_key(NameRef::new(name), &mut key);
                key
            };
            let type_text =
                |e: &Entry| match (e.kind, String::from_utf8_lossy(e.name.as_ref().extension())) {
                    (Kind::Folder, _) => "File folder".to_owned(),
                    (_, ext) if ext.is_empty() => "File".to_owned(),
                    (_, ext) => format!("{} File", ext.to_uppercase()),
                };
            let shown = |e: &Entry| {
                let name = e.name.display().to_lowercase();
                let word = |w: &str| {
                    w.strip_prefix('*')
                        .map_or(name.contains(w), |end| name.ends_with(end))
                };
                !view.hides(e.attrs) && view.filter.split(' ').all(word)
            };
            let mut rows: Vec<_> = self.0.values().filter(|(e, _)| shown(e)).collect();
            rows.sort_by(|(a, a_size), (b, b_size)| {
                let by_name = key(&a.name.display())
                    .cmp(&key(&b.name.display()))
                    .then_with(|| a.name.cmp(&b.name));
                let value = match view.sort.by {
                    SortBy::Name => by_name,
                    SortBy::Modified | SortBy::Created => a.modified.cmp(&b.modified),
                    SortBy::Size if a_size.is_none() || b_size.is_none() => Ordering::Equal,
                    SortBy::Size => a_size.cmp(b_size),
                    SortBy::Type => key(&type_text(a)).cmp(&key(&type_text(b))),
                };
                let folders = view.sort.folders_first && a.kind != b.kind;
                let unknown = view.sort.by == SortBy::Size && a_size.is_none() != b_size.is_none();
                (if folders {
                    a.kind.is_container().cmp(&b.kind.is_container()).reverse()
                } else {
                    Ordering::Equal
                })
                .then(if unknown {
                    a_size.is_none().cmp(&b_size.is_none())
                } else {
                    Ordering::Equal
                })
                .then(if view.sort.descending {
                    value.reverse()
                } else {
                    value
                })
                .then(by_name)
            });
            rows.iter()
                .map(|(e, _)| e.name.display().into_owned())
                .collect()
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 2000, ..Default::default() })]
        #[test]
        fn same_order_as_sorting_from_scratch(start in options(), steps in proptest::collection::vec(step(), 1..40)) {
            let mut model = model(start.clone());
            let mut view = start;
            let mut folder = Folder::default();
            let mut loading = true;
            let mut after_loading = Vec::new();
            let mut holding = false;
            let mut last = model.snapshot();
            // One item, by slot and by the name it should have.
            let mut watched: Option<(Slot, Name)> = None;

            for step in steps.into_iter().chain([Step::Finish, Step::Publish, Step::Release, Step::Publish]) {
                let change = match step {
                    Step::Batch(batch) => {
                        if loading {
                            model.handle(Message::Batch(1, batch.clone()));
                            batch.into_iter().for_each(|e| folder.put(e));
                        }
                        None
                    }
                    Step::Finish => {
                        if std::mem::take(&mut loading) {
                            model.handle(Message::Finished(1, Ok(())));
                            after_loading.drain(..).for_each(|change| folder.apply(change));
                        }
                        None
                    }
                    Step::Add(entry) => Some(Change::Added(entry)),
                    Step::Remove(at) => folder.pick(at).map(Change::Removed),
                    Step::Rename(at, to) => folder.pick(at).map(|from| {
                        // Renaming does not turn a file into a folder.
                        let first = if from.display().starts_with(|c: char| c.is_ascii_uppercase()) { "A" } else { "a" };
                        let name = format!("{first}{}", to.name.display());
                        Change::Renamed { from, to: item(&name, to.size, to.modified.filetime(), to.attrs.bits()) }
                    }),
                    Step::Refresh { drop, add } => {
                        if !loading {
                            let mut now = Folder::default();
                            let kept = folder.0.values().enumerate().filter(|(at, _)| at % 5 != drop).map(|(_, v)| v.clone());
                            now.0.extend(kept.map(|v| (v.0.name.clone(), v)));
                            add.into_iter().for_each(|e| now.put(e));
                            // A folder that was there all the time keeps its counted size, also if it is in `add`.
                            for (name, (entry, size)) in &mut now.0 {
                                if entry.kind.is_container() { *size = folder.0.get(name).and_then(|v| v.1) }
                            }
                            if watched.as_ref().is_some_and(|(_, name)| !now.0.contains_key(name)) { watched = None }
                            model.handle(Message::Started { listing: 1, refresh: true });
                            model.handle(Message::Batch(1, now.0.values().rev().map(|v| v.0.clone()).collect()));
                            model.handle(Message::Finished(1, Ok(())));
                            folder = now;
                            holding = false;
                        }
                        None
                    }
                    Step::View(next) => {
                        holding &= next.sort == view.sort;
                        view = next.clone();
                        model.handle(Message::View(next));
                        None
                    }
                    Step::Hold(at) => {
                        if let Some(slot) = at.checked_rem(last.len()).and_then(|row| last.slot(row)) {
                            model.handle(Message::Hold(slot));
                            holding = true;
                        }
                        None
                    }
                    Step::Release => {
                        model.handle(Message::Release);
                        holding = false;
                        None
                    }
                    Step::FolderSize(at, size) => {
                        // Uses the slot of an older snapshot, as a folder counter does. Only the model knows its name now.
                        if !loading && let Some(slot) = at.checked_rem(last.len()).and_then(|row| last.slot(row)) {
                            model.handle(Message::FolderSize(slot, Some(size)));
                            if model.entries.is_live(slot) && model.entries.kind(slot).is_container() {
                                let name = model.entries.name(slot).to_name();
                                folder.0.get_mut(&name).expect("the same folders").1 = Some(size);
                            }
                        }
                        None
                    }
                    Step::Publish => {
                        last = model.snapshot();
                        let mut slots = last.slots().to_vec();
                        slots.sort();
                        slots.dedup();
                        prop_assert_eq!(slots.len(), last.len(), "an item in two rows");
                        if !loading {
                            prop_assert_eq!(last.total(), folder.0.len());
                            let (mut got, mut want) = (names(&last), folder.rows(&view));
                            if holding {
                                // Held rows are out of place on purpose, but no row may be missing.
                                got.sort();
                                want.sort();
                            }
                            prop_assert_eq!(got, want, "{:?}", view);
                            if let Some((slot, name)) = &watched {
                                let now = last.item(*slot).map(|i| i.name.to_name());
                                prop_assert_eq!(now.as_ref(), Some(name));
                            }
                            watched = last.row(last.len() / 2).map(|i| (i.slot, i.name.to_name()));
                        }
                        None
                    }
                };
                let Some(change) = change else { continue };
                model.handle(Message::Changes(vec![change.clone()]));
                if loading {
                    after_loading.push(change);
                    continue;
                }
                watched = match (watched, &change) {
                    (Some((_, name)), Change::Removed(gone)) if name == *gone => None,
                    (Some((slot, name)), Change::Renamed { from, to }) if name == *from => Some((slot, to.name.clone())),
                    (Some((_, name)), Change::Renamed { to, .. }) if name == to.name => None, // was replaced
                    (watched, _) => watched,
                };
                folder.apply(change);
            }
        }
    }
}
