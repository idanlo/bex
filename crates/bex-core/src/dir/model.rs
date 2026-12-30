//! The part of a directory that runs on `bex-model`: takes in batches and changes, keeps the order, makes snapshots.
//!
//! Only this file knows how the order is kept up to date. It can be made faster without touching a caller.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use super::{
    Change,
    entries::{Arena, CHUNK_SLOTS, Entries, Slot},
    group::{Group, GroupBy, Letters, of_size},
    snapshot::{FileType, LoadState, Snapshot, Timing},
    view::{Matcher, SortBy, ViewOptions},
};
use crate::{
    backend::Caps,
    entry::{Entry, FileId, Kind},
    error::Result,
    location::{Location, Scheme},
    name::{Name, NameRef},
    sort::SortKeyer,
    wtf8,
};

/// Snapshots are published at most this often while a folder loads or changes (architecture.md, section 4).
pub(super) const PUBLISH_EVERY: Duration = Duration::from_millis(50);

/// A snapshot that is made in less may go out between the others.
const QUICK_PUBLISH: Duration = Duration::from_millis(8);

/// Items that wait to be sorted in are searched one by one. With more than this, changes sort them in first.
const MAX_PENDING: usize = 512;

/// Types whose name is remembered. A folder of old logs can have thousands of "types", one per day; this is more than
/// anybody meets otherwise, and about 400 KB.
const MOST_TYPE_NAMES: usize = 4096;

/// The most bytes that an extension and its name may have together to be remembered. Windows' names are 80 letters at most.
const LONGEST_TYPE_NAME: usize = 512;

/// What Windows calls the types of files, for all folders of a [`DirEngine`](super::DirEngine): the rows of a folder have
/// the right text from the start then, and only a type that nobody has seen yet gets its name later.
///
/// Whoever hears that Windows' file associations have changed calls [`forget`](Self::forget).
#[derive(Default)]
pub struct TypeNames(Mutex<KnownTypes>);

#[derive(Default)]
struct KnownTypes {
    /// How often everything was forgotten.
    round: u64,
    /// By extension, in lower case and without a dot.
    names: HashMap<Arc<str>, Arc<str>>,
}

impl TypeNames {
    /// Take it before Windows is asked, for [`learn`](Self::learn).
    pub fn round(&self) -> u64 {
        self.0.lock().round
    }

    /// What Windows calls files with this extension, if it has been asked before.
    pub fn get(&self, extension: &str) -> Option<Arc<str>> {
        self.0.lock().names.get(extension).cloned()
    }

    /// Remembers an answer. `false` if everything was forgotten since the question: the answer can be out of date.
    pub fn learn(&self, round: u64, names: &[(Arc<str>, Arc<str>)]) -> bool {
        let mut known = self.0.lock();
        if known.round != round {
            return false;
        }
        for (extension, name) in names {
            if extension.len() + name.len() > LONGEST_TYPE_NAME {
                continue;
            }
            if known.names.len() >= MOST_TYPE_NAMES && !known.names.contains_key(extension) {
                known.names.clear();
            }
            known.names.insert(extension.clone(), name.clone());
        }
        true
    }

    /// Forgets everything: file associations changed.
    pub fn forget(&self) {
        let mut known = self.0.lock();
        known.round += 1;
        known.names = HashMap::new();
    }
}

/// What the model is told. In the order things happened.
pub(super) enum Message {
    Caps(Caps),
    /// A listing with this number starts.
    Started(u64, Start),
    /// A part of a listing. The number says which: leftovers of a cancelled one are dropped.
    Batch(u64, Vec<Entry>),
    /// Items that a search found in one folder.
    Found(Arc<Location>, Vec<Entry>),
    /// The listing has ended. `Ok(true)`: there is more, for when somebody asks.
    Finished(u64, Result<bool>),
    /// Changes to items in this folder, or in the one that is open.
    Changes(Option<Location>, Vec<Change>),
    /// The same as a watcher tells it. It can't tell a renamed file from one that was written under another name and
    /// then put in place of the old one, which is how most programs save. So if there was an item with the new name,
    /// that one stays, with its place in the selection, and gets the new data.
    Noticed(Vec<Change>),
    View(ViewOptions),
    TypeNames(Vec<(Arc<str>, Arc<str>)>),
    /// The same folder, as the disk writes its path.
    Respelled(Location),
    FolderSize(Slot, Option<u64>),
    Hold(Slot),
    Release,
}

/// How a listing starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Start {
    /// From nothing.
    New,
    /// To compare with what is there.
    Again,
    /// To add what comes after the part that is there.
    More,
}

/// When a snapshot with the news has to be out.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Urgency {
    /// Nothing changed.
    None,
    /// Within [`PUBLISH_EVERY`] of the last one.
    Soon,
    /// At once: the first rows, the end of the listing, or the answer to something the person did.
    Now,
}

/// An item that keeps its place, with everything that decided the place when it was held.
struct Held {
    slot: Slot,
    was: Entry,
    size: Option<u64>,
    file_type: u32,
    /// It was in view, and stays there whatever the filter says about its new name.
    shown: bool,
}

/// Which items with a name a change was about.
#[derive(Clone, Copy, Default)]
struct Touched {
    file: bool,
    container: bool,
}

/// Folders with a number each, which is all an item has to remember.
#[derive(Default)]
struct Places {
    list: Arc<Vec<Arc<Location>>>,
    /// By [`Location::folder_key`].
    numbers: HashMap<String, u32>,
}

pub(super) struct Model {
    location: Location,
    caps: Option<Caps>,
    keyer: Arc<dyn SortKeyer>,
    /// The folders that search results are in. `None` for an ordinary folder.
    places: Option<Places>,
    /// Order of the places. Empty: has to be worked out again.
    place_ranks: Vec<u32>,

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
    /// Of all folders.
    pub(super) type_names: Arc<TypeNames>,

    view: ViewOptions,
    matcher: Option<Matcher>,
    /// Names as the filter wants them, made when the first one is set.
    plain: Option<Arena>,

    held: Vec<Held>,

    listing: u64,
    /// The last one that ended, however it did.
    ended: u64,
    refresh: Option<Vec<Entry>>,
    state: LoadState,
    /// Names that something happened to since the listing began. The listing may have read them before that, so what
    /// it says about them is ignored: we know better.
    touched: HashMap<Name, Touched>,
    /// Names that search results were given by a rename, with the number of their folder.
    given: HashSet<(u32, Name)>,

    opened: Instant,
    timing: Timing,
    sequence: u64,
    content: u64,
    pub(super) unpublished: bool,
    pub(super) last_publish: Option<Instant>,
    /// How long making the last snapshot took.
    pub(super) publish_took: Duration,
}

impl Model {
    /// An empty folder that is about to be listed. `collected`: it will hold search results from many folders.
    pub fn new(
        location: Location,
        keyer: Arc<dyn SortKeyer>,
        view: ViewOptions,
        collected: bool,
    ) -> Self {
        Self {
            location,
            caps: None,
            keyer,
            places: collected.then(Default::default),
            place_ranks: Vec::new(),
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
            type_names: Arc::default(),
            matcher: Matcher::new(&view.filter),
            view,
            plain: None,
            held: Vec::new(),
            listing: 0,
            ended: 0,
            refresh: None,
            state: LoadState::Loading,
            touched: HashMap::new(),
            given: HashSet::new(),
            opened: Instant::now(),
            timing: Timing::default(),
            sequence: 0,
            content: 0,
            unpublished: false,
            last_publish: None,
            publish_took: Duration::ZERO,
        }
    }

    /// How long until the next snapshot may go out. `None` before the first one: nobody waits for news yet.
    pub fn next_publish(&self) -> Option<Duration> {
        // A folder of a million items takes a while to put together. Doing that all the time would leave none for
        // taking in the rest of the listing.
        let every = PUBLISH_EVERY.max(4 * self.publish_took);
        Some(every.saturating_sub(self.last_publish?.elapsed()))
    }

    /// Takes in one message.
    pub fn handle(&mut self, message: Message) -> Urgency {
        let urgency = match message {
            Message::Caps(caps) => {
                let news = self.caps != Some(caps);
                self.caps = Some(caps);
                if news { Urgency::Soon } else { Urgency::None }
            }
            Message::Started(listing, start) => {
                self.start(listing, start);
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
                self.add_all(&batch, 0)
            }
            Message::Found(place, batch) => {
                let place = self.place_number(place);
                self.add_all(&batch, place)
            }
            Message::Finished(listing, result) => {
                self.ended = listing; // first: whoever waits for it has to hear of it also when the rest panics
                self.finish(result);
                Urgency::Now
            }
            Message::Changes(place, changes) => self.change_all(place, changes, false),
            Message::Noticed(changes) => self.change_all(None, changes, true),
            Message::View(view) => {
                if view == self.view {
                    return Urgency::None;
                }
                if view.sort != self.view.sort
                    || view.group != self.view.group
                    || view.filter != self.view.filter
                {
                    self.release();
                }
                if view.filter != self.view.filter {
                    self.matcher = Matcher::new(&view.filter);
                }
                self.view = view;
                Urgency::Now
            }
            Message::TypeNames(names) => self.set_type_names(names),
            Message::Respelled(location) => {
                self.location = location;
                Urgency::Soon
            }
            Message::FolderSize(slot, size) => {
                if !self.entries.is_live(slot)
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
                self.hold(slot);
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

    fn start(&mut self, listing: u64, start: Start) {
        self.listing = listing;
        // With nothing on screen yet there is nothing to compare with, and the first rows should show at once.
        let compare =
            start == Start::Again && (self.live > 0 || !matches!(self.state, LoadState::Loading));
        self.refresh = compare.then(Vec::new);
        self.state = if compare {
            LoadState::Refreshing
        } else {
            LoadState::Loading
        };
        if start != Start::More {
            self.touched.clear(); // it reads everything after those changes
        }
    }

    fn finish(&mut self, result: Result<bool>) {
        let refreshed = self.refresh.take();
        if refreshed.is_none() {
            self.timing
                .listed
                .get_or_insert_with(|| self.opened.elapsed());
        }
        self.state = match result {
            Ok(more) => {
                match refreshed {
                    Some(entries) => self.compare(entries),
                    None if self.places.is_none() => self.drop_doubles(),
                    None => {}
                }
                if more {
                    LoadState::Partial
                } else {
                    self.touched.clear();
                    LoadState::Done
                }
            }
            Err(e) if e.is_cancelled() => LoadState::Stopped,
            Err(e) => LoadState::Failed(e),
        };
    }

    // --- Items -------------------------------------------------------------------------------------------------

    fn add_all(&mut self, batch: &[Entry], place: u32) -> Urgency {
        self.timing
            .first_batch
            .get_or_insert_with(|| self.opened.elapsed());
        let first = self.live == 0 && !batch.is_empty();
        let start = Instant::now();
        for entry in batch {
            if self.is_touched(entry.name.as_ref(), entry.kind) {
                continue;
            }
            match self.given_to(entry, place) {
                Some(slot) => self.update(slot, entry),
                None => self.add(entry, place),
            }
        }
        self.timing.sorting += start.elapsed();
        if first { Urgency::Now } else { Urgency::Soon }
    }

    /// The search result that was renamed to this before the search came to it.
    fn given_to(&self, entry: &Entry, place: u32) -> Option<Slot> {
        // Nearly always empty, and this is asked for every item of a listing.
        let is_given = !self.given.is_empty() && self.given.contains(&(place, entry.name.clone()));
        is_given
            .then(|| self.find_like(entry.name.as_ref(), entry.kind, place))
            .flatten()
    }

    fn add(&mut self, entry: &Entry, place: u32) {
        let file_type = self.type_index(entry);
        let Some(slot) = self.entries.push(entry, file_type, place) else {
            return;
        };
        self.write_name_data(slot);
        self.pending.push(slot);
        self.live += 1;
    }

    /// The number of a folder that search results are in.
    fn place_number(&mut self, place: Arc<Location>) -> u32 {
        let Some(Places { list, numbers }) = &mut self.places else {
            return 0;
        };
        // One folder often comes in several batches in a row, and working out a key takes longer than this.
        if list.last().is_some_and(|last| Arc::ptr_eq(last, &place)) {
            return list.len() as u32 - 1;
        }
        *numbers.entry(place.folder_key()).or_insert_with(|| {
            self.place_ranks.clear();
            Arc::make_mut(list).push(place);
            list.len() as u32 - 1
        })
    }

    /// Sort key and the name for filters, from the current name.
    fn write_name_data(&mut self, slot: Slot) {
        let name = self.entries.name(slot);
        self.keys.set(slot, |out| self.keyer.push_key(name, out));
        self.write_plain_name(slot);
    }

    /// The name for filters alone.
    fn write_plain_name(&mut self, slot: Slot) {
        if let Some(plain) = &mut self.plain {
            let name = self.entries.name(slot).as_bytes();
            plain.set(slot, |out| wtf8::push_plain(name, out));
        }
    }

    // --- Changes -----------------------------------------------------------------------------------------------

    fn change_all(
        &mut self,
        place: Option<Location>,
        changes: Vec<Change>,
        noticed: bool,
    ) -> Urgency {
        let place = match (&self.places, place) {
            (None, _) => 0,
            // Names alone say nothing here: there can be a thousand files called `index.js`.
            (Some(_), None) => return Urgency::None,
            (Some(places), Some(place)) => match places.numbers.get(&place.folder_key()) {
                Some(&number) => number,
                None => return Urgency::None, // nothing was found there
            },
        };
        if changes.is_empty() {
            return Urgency::None;
        }
        let was = (self.live, self.content);
        for change in changes {
            if self.pending.len() >= MAX_PENDING {
                self.settle();
            }
            self.change(change, place, noticed);
        }
        // An item that is replaced leaves the count as it was, but never without other news.
        if was == (self.live, self.content) && !self.any_removed {
            Urgency::None
        } else {
            Urgency::Soon
        }
    }

    fn change(&mut self, change: Change, place: u32, noticed: bool) {
        match change {
            Change::Added(entry) | Change::Modified(entry) => {
                self.touch(entry.name.as_ref(), Some(entry.kind.is_container()));
                self.put(&entry, place);
            }
            Change::Removed(name, kind) => {
                let container = kind.map(Kind::is_container);
                self.touch(name.as_ref(), container);
                while let Some(slot) = self.find(name.as_ref(), container, place) {
                    self.remove(slot);
                }
            }
            Change::Renamed { from, to } => {
                let container = Some(to.kind.is_container());
                self.touch(from.as_ref(), container);
                self.touch(to.name.as_ref(), container);
                if self.places.is_some() {
                    self.given.insert((place, to.name.clone()));
                }
                match self.find_like(from.as_ref(), to.kind, place) {
                    Some(slot) => self.rename(slot, &to, noticed),
                    None => self.put(&to, place),
                }
            }
        }
    }

    /// Whether a file and a folder can have the same name here. In S3 a file `a` and a folder `a/` can.
    fn allows_twins(&self) -> bool {
        self.location.scheme() == Scheme::S3
    }

    /// Remembers that a listing that is running, or will go on later, may have old news about a name.
    fn touch(&mut self, name: NameRef<'_>, container: Option<bool>) {
        if self.places.is_some() || !(self.is_listing() || self.state == LoadState::Partial) {
            return;
        }
        // Where a name is unique, a folder that took it took it from a file.
        let container = container.filter(|_| self.allows_twins());
        let touched = self.touched.entry(name.to_name()).or_default();
        touched.file |= container != Some(true);
        touched.container |= container != Some(false);
        if self.state == LoadState::Loading {
            self.drop_doubles_of(name);
        }
    }

    fn is_touched(&self, name: NameRef<'_>, kind: Kind) -> bool {
        // Nearly always empty, and this is asked for every item of a listing.
        !self.touched.is_empty()
            && self.touched.get(&name.to_name()).is_some_and(|touched| {
                if kind.is_container() {
                    touched.container
                } else {
                    touched.file
                }
            })
    }

    /// Adds an item, or updates the one with its name.
    fn put(&mut self, entry: &Entry, place: u32) {
        match self.find_like(entry.name.as_ref(), entry.kind, place) {
            Some(slot) => self.update(slot, entry),
            // A search result that nobody searched for: it may not match.
            None if self.places.is_some() => {}
            None => self.add(entry, place),
        }
    }

    fn update(&mut self, slot: Slot, entry: &Entry) {
        if self.entries.same_as(slot, entry) {
            return;
        }
        let file_type = self.type_index(entry);
        // Folders come before files with the same name.
        let moves = self.entries.kind(slot).is_container() != entry.kind.is_container();
        if moves {
            self.take_out(slot);
        }
        self.entries.update(slot, entry, file_type);
        self.content += 1;
        if moves {
            self.pending.push(slot);
        }
    }

    fn rename(&mut self, slot: Slot, to: &Entry, noticed: bool) {
        // The new name can belong to a file that this one replaced.
        let place = self.entries.folder(slot);
        while let Some(other) = self
            .find_like(to.name.as_ref(), to.kind, place)
            .filter(|&other| other != slot)
        {
            if noticed {
                self.update(other, to);
                return self.remove(slot);
            }
            self.remove(other);
        }
        if self.entries.name(slot) == to.name.as_ref() {
            return self.update(slot, to);
        }
        if self.held(slot).is_some() {
            // Keeps its place: the name and the key it was held with stay in charge of the order until `release`.
            self.update(slot, to);
            return self.write_plain_name(slot);
        }
        self.take_out(slot);
        self.update_apart(slot, to);
        self.write_name_data(slot);
        self.pending.push(slot);
    }

    /// Updates an item that is not in the order at the moment.
    fn update_apart(&mut self, slot: Slot, entry: &Entry) {
        let file_type = self.type_index(entry);
        self.entries.update(slot, entry, file_type);
        self.content += 1;
    }

    fn remove(&mut self, slot: Slot) {
        if let Some(at) = self.held.iter().position(|held| held.slot == slot) {
            self.take_out(slot); // while the name it is sorted by is still known
            self.held.swap_remove(at);
        }
        self.entries.remove(slot);
        self.live -= 1;
        self.any_removed = true;
    }

    /// Takes a live item out of the order, because what decides its place is about to change.
    fn take_out(&mut self, slot: Slot) {
        if let Some(at) = self.pending.iter().position(|&s| s == slot) {
            self.pending.swap_remove(at);
            return;
        }
        let at = self
            .by_name
            .partition_point(|&s| self.compare_names(s, slot) == Ordering::Less);
        debug_assert_eq!(self.by_name.get(at), Some(&slot), "the order is broken");
        if self.by_name.get(at) == Some(&slot) {
            self.by_name.remove(at);
        }
    }

    fn held(&self, slot: Slot) -> Option<&Held> {
        self.held.iter().find(|held| held.slot == slot)
    }

    fn hold(&mut self, slot: Slot) {
        if !self.entries.is_live(slot) || self.held(slot).is_some() {
            return;
        }
        self.make_plain_names();
        self.held.push(Held {
            slot,
            was: self.entries.entry(slot),
            size: self.entries.size(slot),
            file_type: self.entries.file_type(slot),
            shown: self.shows(slot),
        });
    }

    /// Lets held items move to where they belong. Whether there were any.
    fn release(&mut self) -> bool {
        let any = !self.held.is_empty();
        while let Some(held) = self.held.last() {
            let slot = held.slot;
            if self.entries.name(slot) == held.was.name.as_ref() {
                self.held.pop();
                continue;
            }
            self.take_out(slot); // while the name it is sorted by is still known
            self.held.pop();
            self.write_name_data(slot);
            self.pending.push(slot);
        }
        any
    }

    /// The live item with this name now, and of this kind if there can be one of each.
    fn find_like(&self, name: NameRef<'_>, kind: Kind, place: u32) -> Option<Slot> {
        let container = Some(kind.is_container());
        self.find(name, container, place).or_else(|| {
            // A file that was replaced by a folder of that name.
            (!self.allows_twins())
                .then(|| self.find(name, None, place))
                .flatten()
        })
    }

    /// The live item with exactly this name now, and of this kind if one is given.
    fn find(&self, name: NameRef<'_>, container: Option<bool>, place: u32) -> Option<Slot> {
        match container {
            Some(container) => self.named(name, container, place).next(),
            None => (self.named(name, true, place).next())
                .or_else(|| self.named(name, false, place).next()),
        }
    }

    /// The live items with exactly this name now: one, but for a listing that said it twice. Can give one twice.
    fn named(&self, name: NameRef<'_>, container: bool, place: u32) -> impl Iterator<Item = Slot> {
        let mut key = Vec::new();
        self.keyer.push_key(name, &mut key);
        let wanted = move |s: Slot| {
            let (other, file, folder, _) = self.order_among_equals(s);
            let among_equals = (other, file, folder).cmp(&(name, !container, place));
            self.keys.get(s).cmp(&key).then(among_equals)
        };
        let from = self.by_name.partition_point(|&s| wanted(s).is_lt());
        let sorted = self.by_name[from..].iter().copied();
        let sorted = sorted.take_while(move |&s| wanted(s).is_eq());
        sorted
            .chain(self.held.iter().map(|held| held.slot))
            .chain(self.pending.iter().copied())
            .filter(move |&slot| {
                self.entries.is_live(slot)
                    && self.entries.name(slot) == name
                    && self.entries.folder(slot) == place
                    && self.entries.kind(slot).is_container() == container
            })
    }

    /// The name that decides an item's place: not the current one while the item is held.
    fn sorted_name(&self, slot: Slot) -> NameRef<'_> {
        if self.held.is_empty() {
            return self.entries.name(slot);
        }
        self.held(slot)
            .map_or_else(|| self.entries.name(slot), |held| held.was.name.as_ref())
    }

    // --- Listing again -----------------------------------------------------------------------------------------

    /// Brings the model in line with a complete new listing. Items that are still there keep their slots, also when
    /// they were renamed and the file system has ids. Names that changed since it began are left as they are.
    fn compare(&mut self, mut now: Vec<Entry>) {
        now.retain(|entry| !self.is_touched(entry.name.as_ref(), entry.kind));
        let mut old: Vec<Slot> = (0..self.entries.slots())
            .map(Slot)
            .filter(|&s| self.entries.is_live(s))
            .filter(|&s| !self.is_touched(self.entries.name(s), self.entries.kind(s)))
            .collect();
        let old_key = |s: Slot| (self.entries.name(s), self.entries.kind(s).is_container());
        old.sort_unstable_by(|&a, &b| old_key(a).cmp(&old_key(b)));
        now.sort_by(|a, b| (&a.name, a.kind.is_container()).cmp(&(&b.name, b.kind.is_container())));
        now.dedup_by(|later, earlier| {
            let same = later.name == earlier.name
                && later.kind.is_container() == earlier.kind.is_container();
            if same {
                std::mem::swap(later, earlier); // the first of two is dropped: the other is newer
            }
            same
        });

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
                    if self.pending.len() >= MAX_PENDING {
                        self.settle();
                    }
                    self.rename(slot, entry, false);
                }
                None => self.add(entry, 0),
            }
        }
        gone.into_iter()
            .filter(|slot| !renamed.contains(slot) && self.entries.is_live(*slot))
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|slot| self.remove(slot));
    }

    /// A folder that changes while it is read can give the same name twice.
    fn drop_doubles(&mut self) {
        self.settle();
        let same = |a: &Slot, b: &Slot| {
            self.entries.name(*a) == self.entries.name(*b)
                && self.entries.kind(*a).is_container() == self.entries.kind(*b).is_container()
        };
        let doubles: Vec<Vec<Slot>> = self
            .by_name
            .chunk_by(same)
            .filter(|equal| equal.len() > 1)
            .map(<[Slot]>::to_vec)
            .collect();
        doubles.into_iter().for_each(|equal| self.merge(equal));
    }

    /// The same for one name, before something else happens to it.
    fn drop_doubles_of(&mut self, name: NameRef<'_>) {
        for container in [true, false] {
            let equal = self.named(name, container, 0).collect();
            self.merge(equal);
        }
    }

    /// Makes one item of several with the same name. The one that came first stays, because it may be selected by now,
    /// and gets what was said last.
    fn merge(&mut self, mut equal: Vec<Slot>) {
        equal.sort_unstable();
        equal.dedup();
        if let [first, others @ ..] = &equal[..]
            && let Some(last) = others.last()
        {
            self.update(*first, &self.entries.entry(*last));
            others.iter().for_each(|&slot| self.remove(slot));
        }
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
        let known = (kind == Kind::File).then(|| self.type_names.get(extension));
        let name = match kind {
            Kind::File if let Some(Some(name)) = &known => name.to_string(),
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
        // The person is looking at the made-up name. Only where a snapshot is much work it waits for its turn.
        match self.publish_took < QUICK_PUBLISH {
            true => Urgency::Now,
            false => Urgency::Soon,
        }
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

    /// Name order: the key, then what [`order_among_equals`](Self::order_among_equals) says.
    fn compare_names(&self, a: Slot, b: Slot) -> Ordering {
        self.keys
            .get(a)
            .cmp(self.keys.get(b))
            .then_with(|| self.order_among_equals(a).cmp(&self.order_among_equals(b)))
    }

    /// For equal keys: the raw name, which tells apart names that differ only in case, then folders before files, then
    /// the folder it was found in, then arrival.
    fn order_among_equals(&self, slot: Slot) -> (NameRef<'_>, bool, u32, Slot) {
        let file = !self.entries.kind(slot).is_container();
        (
            self.sorted_name(slot),
            file,
            self.entries.folder(slot),
            slot,
        )
    }

    /// Brings `by_name` up to date: drops removed items and merges in the pending ones.
    fn settle(&mut self) {
        if std::mem::take(&mut self.any_removed) {
            self.by_name.retain(|&s| self.entries.is_live(s));
            self.pending.retain(|&s| self.entries.is_live(s));
        }
        // Nothing in the order is gone any more, so nobody needs the names of what is.
        self.entries.tidy(|first| {
            self.keys.drop_chunk(first);
            if let Some(plain) = &mut self.plain {
                plain.drop_chunk(first);
            }
        });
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

    /// Whether an item is in view: not hidden, and the filter lets it through. A held one stays as it was.
    fn shows(&self, slot: Slot) -> bool {
        if !self.held.is_empty()
            && let Some(held) = self.held(slot)
            && held.shown
        {
            return true;
        }
        !self.view.hides(self.entries.attrs(slot))
            && match (&self.matcher, &self.plain) {
                (Some(matcher), Some(plain)) => matcher.matches(plain.get(slot)),
                _ => true,
            }
    }

    /// What decides the place of an item, as a number, when the order is not by name. The first part puts items without
    /// a value last in both directions. `classes`: storage classes in order.
    fn sort_value(&self, slot: Slot, classes: &HashMap<Arc<str>, u64>) -> (bool, u64) {
        let e = &self.entries;
        let held = if self.held.is_empty() {
            None
        } else {
            self.held(slot)
        };
        let size = || held.map_or_else(|| e.size(slot), |held| held.size);
        let extra = || held.map_or_else(|| e.extra(slot), |held| held.was.extra.as_ref());
        match self.view.sort.by {
            SortBy::Name => (false, 0),
            SortBy::Modified => {
                let time = held.map_or_else(|| e.modified(slot), |held| held.was.modified);
                (false, time.filetime() as u64)
            }
            SortBy::Created => {
                let time = held.map_or_else(|| e.created(slot), |held| held.was.created);
                (false, time.filetime() as u64)
            }
            SortBy::Size => (size().is_none(), size().unwrap_or(0)),
            SortBy::Type => {
                let file_type = held.map_or_else(|| e.file_type(slot), |held| held.file_type);
                (false, self.type_ranks[file_type as usize] as u64)
            }
            SortBy::Arrival => (false, slot.0 as u64),
            SortBy::Folder => {
                let rank = self.place_ranks.get(e.folder(slot) as usize);
                (false, rank.copied().unwrap_or(0) as u64)
            }
            SortBy::StorageClass => {
                let class = extra().and_then(|extra| classes.get(extra.storage_class.as_ref()?));
                (class.is_none(), class.copied().unwrap_or(0))
            }
        }
    }

    /// The storage classes there are, with their place in the order of their names.
    fn storage_classes(&self) -> HashMap<Arc<str>, u64> {
        let class = |&s: &Slot| self.entries.extra(s)?.storage_class.clone();
        let names: HashSet<Arc<str>> = self.by_name.iter().filter_map(class).collect();
        let held = self.held.iter().filter_map(|h| h.was.extra.as_ref());
        let held = held.filter_map(|extra| extra.storage_class.clone());
        let mut names: Vec<_> = names.into_iter().chain(held).collect();
        names.sort();
        names.dedup();
        names.into_iter().zip(0..).collect()
    }

    /// Position of each place when sorted by its address, part by part: what is in a folder follows it directly.
    fn rank_places(&mut self) {
        let Some(Places { list: places, .. }) = &self.places else {
            return;
        };
        if self.place_ranks.len() == places.len() {
            return;
        }
        let key = |place: &Arc<Location>| {
            let mut key = Vec::new();
            for part in place.to_string().split(['\\', '/']) {
                self.keyer.push_key(NameRef::new(part), &mut key);
                key.push(0); // before everything a longer name can go on with
            }
            key
        };
        let mut sorted: Vec<(Vec<u8>, usize)> = places.iter().map(key).zip(0..).collect();
        sorted.sort();
        self.place_ranks = vec![0; sorted.len()];
        for (rank, (_, number)) in sorted.into_iter().enumerate() {
            self.place_ranks[number] = rank as u32;
        }
    }

    /// Puts the rows of a group together, each group in the order that the rows have now.
    fn group(&mut self, order: &mut Vec<Slot>) -> Vec<Group> {
        let Some(grouping) = self.view.group else {
            return Vec::new();
        };
        let start = Instant::now();
        let letters = Letters::new(|text| {
            let mut key = Vec::new();
            self.keyer.push_key(NameRef::new(text), &mut key);
            key
        });
        let e = &self.entries;
        let group_of = |&slot: &Slot| {
            let held = if self.held.is_empty() {
                None
            } else {
                self.held(slot)
            };
            let group = match grouping.by {
                // The key of a held item is the one of the name it was held with.
                GroupBy::Name => letters.group(self.keys.get(slot)),
                GroupBy::Modified(_) => {
                    let time = held.map_or_else(|| e.modified(slot), |held| held.was.modified);
                    grouping.by.of_time(time)
                }
                GroupBy::Type => {
                    let file_type = held.map_or_else(|| e.file_type(slot), |held| held.file_type);
                    self.type_ranks[file_type as usize] as usize
                }
                GroupBy::Size => {
                    let size = held.map_or_else(|| e.size(slot), |held| held.size);
                    of_size(size.filter(|_| !e.kind(slot).is_container()))
                }
            };
            group as u32
        };
        let groups: Vec<u32> = order.iter().map(group_of).collect();
        // There are few groups, so counting is quicker than sorting.
        let mut counts = vec![0; groups.iter().max().map_or(0, |&last| last as usize + 1)];
        groups.iter().for_each(|&group| counts[group as usize] += 1);
        let mut headers = Vec::new();
        let mut next = vec![0; counts.len()];
        let mut row = 0;
        for at in 0..counts.len() {
            let group = if grouping.descending {
                counts.len() - 1 - at
            } else {
                at
            };
            if counts[group] == 0 {
                continue;
            }
            next[group] = row;
            headers.push((group, row..row + counts[group]));
            row += counts[group];
        }
        let mut grouped = order.clone();
        for (&slot, &group) in order.iter().zip(&groups) {
            let row = &mut next[group as usize];
            grouped[*row] = slot;
            *row += 1;
        }
        let headers = headers
            .into_iter()
            .map(|(group, rows)| Group {
                name: match grouping.by.name(group) {
                    Some(name) => name.into(),
                    None => {
                        let file_type = self.type_ranks.iter().position(|&r| r as usize == group);
                        file_type.map_or_else(Default::default, |at| self.types[at].name.clone())
                    }
                },
                rows,
            })
            .collect();
        *order = grouped;
        self.timing.sorting += start.elapsed();
        headers
    }

    /// The rows to show, and how many of them are leading folders.
    fn build_order(&mut self) -> (Vec<Slot>, usize) {
        let start = Instant::now();
        let sort = self.view.sort;
        let shown = self.by_name.iter().copied().filter(|&s| self.shows(s));
        let mut order: Vec<Slot> = if sort.by == SortBy::Name {
            shown.collect()
        } else {
            let classes = match sort.by {
                SortBy::StorageClass => self.storage_classes(),
                _ => HashMap::new(),
            };
            // Position in name order settles equal values without looking at a name again.
            let mut keyed: Vec<(bool, u64, u32, Slot)> = shown
                .zip(0..)
                .map(|(s, rank)| {
                    let (unknown, value) = self.sort_value(s, &classes);
                    let value = if sort.descending { !value } else { value };
                    (unknown, value, rank, s)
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
            let (mut first, files): (Vec<_>, Vec<_>) = order
                .into_iter()
                .partition(|&s| self.entries.kind(s).is_container());
            folders = first.len();
            first.extend(files);
            order = first;
        }
        self.timing.sorting += start.elapsed();
        (order, folders)
    }

    /// Prepares the names for the filter, if there is one and nobody did yet.
    fn make_plain_names(&mut self) {
        if self.matcher.is_none() || self.plain.is_some() {
            return;
        }
        let mut plain = Arena::default();
        for first in (0..self.entries.slots()).step_by(CHUNK_SLOTS as usize) {
            if self.entries.is_dropped(Slot(first)) {
                plain.skip_chunk();
                continue;
            }
            for slot in (first..self.entries.slots().min(first + CHUNK_SLOTS)).map(Slot) {
                plain.set(slot, |out| {
                    wtf8::push_plain(self.entries.name(slot).as_bytes(), out)
                });
            }
        }
        self.plain = Some(plain);
    }

    /// The state of things now, for the UI.
    pub fn snapshot(&mut self) -> Snapshot {
        self.settle();
        match self.view.sort.by {
            SortBy::Type => self.rank_types(),
            SortBy::Folder => self.rank_places(),
            _ => {}
        }
        if matches!(self.view.group.map(|group| group.by), Some(GroupBy::Type)) {
            self.rank_types();
        }
        self.make_plain_names();
        let (mut order, mut folders) = self.build_order();
        let groups = self.group(&mut order);
        if !groups.is_empty() {
            folders = 0;
        }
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
            places: self
                .places
                .as_ref()
                .map(|places| places.list.clone())
                .unwrap_or_default(),
            caps: self.caps,
            entries: self.entries.clone(),
            types: self.types.clone(),
            order,
            folders,
            groups,
            view: self.view.clone(),
            state: self.state.clone(),
            total: self.live,
            hidden,
            sequence: self.sequence,
            ended: self.ended,
            content: self.content,
            timing: self.timing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dir::{Date, Days, Grouping, Selection, Sort},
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
            false,
        );
        model.handle(Message::Started(1, Start::New));
        model
    }

    fn changes(changes: Vec<Change>) -> Message {
        Message::Changes(None, changes)
    }

    fn renamed(from: &str, to: Entry) -> Change {
        Change::Renamed {
            from: from.into(),
            to,
        }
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
        model.handle(Message::Finished(1, Ok(false)));
        model
    }

    fn grouped(by: GroupBy, descending: bool, sort: Sort) -> ViewOptions {
        ViewOptions {
            sort,
            group: Some(Grouping { by, descending }),
            ..Default::default()
        }
    }

    /// Every header with what is under it.
    fn groups(snapshot: &Snapshot) -> Vec<(String, Vec<String>)> {
        let names = names(snapshot);
        let groups = snapshot.groups().iter();
        groups
            .map(|group| (group.name.to_string(), names[group.rows.clone()].to_vec()))
            .collect()
    }

    fn shown(groups: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        let owned = |names: &[&str]| names.iter().map(|&name| name.into()).collect();
        let groups = groups.iter();
        groups
            .map(|(name, rows)| ((*name).into(), owned(rows)))
            .collect()
    }

    #[test]
    fn groups_keep_the_order_of_the_rows() {
        let items = || {
            vec![
                Entry::file("10.txt", 5),
                Entry::file("apple.pdf", 0),
                Entry::file("Quince.txt", 20_000),
                Entry::folder("house"),
                Entry::file("banana.txt", 7),
                Entry::file("_first.txt", 5),
                Entry::file("\u{5d0}.pdf", 5),
                Entry::file("igloo.txt", 5),
            ]
        };
        let by_name = Sort::new(SortBy::Name);
        let of = |view: ViewOptions| groups(&filled(items(), view).snapshot());
        assert_eq!(
            of(grouped(GroupBy::Name, false, by_name)),
            shown(&[
                ("0 \u{2013} 9", &["10.txt"]),
                ("A \u{2013} H", &["house", "apple.pdf", "banana.txt"]),
                ("I \u{2013} P", &["igloo.txt"]),
                ("Q \u{2013} Z", &["Quince.txt"]),
                ("Other", &["_first.txt", "\u{5d0}.pdf"]),
            ])
        );
        assert_eq!(
            of(grouped(GroupBy::Size, true, by_name.reversed())),
            shown(&[
                ("Unspecified", &["house"]),
                ("Small (16 KB - 1 MB)", &["Quince.txt"]),
                (
                    "Tiny (0 - 16 KB)",
                    &[
                        "\u{5d0}.pdf",
                        "igloo.txt",
                        "banana.txt",
                        "10.txt",
                        "_first.txt"
                    ]
                ),
                ("Empty (0 KB)", &["apple.pdf"]),
            ])
        );
        let of_types = of(grouped(GroupBy::Type, false, Sort::new(SortBy::Size)));
        assert_eq!(of_types[0], shown(&[("File folder", &["house"])])[0]);
        assert_eq!(
            of_types[1],
            shown(&[("PDF File", &["\u{5d0}.pdf", "apple.pdf"])])[0]
        );
        assert_eq!(of_types[2].1[..2], ["Quince.txt", "banana.txt"]);
    }

    #[test]
    fn groups_come_and_go_with_their_items() {
        let mut model = filled(
            vec![Entry::file("a", 1), Entry::file("b", 0)],
            grouped(GroupBy::Size, false, Sort::default()),
        );
        let count = |snapshot: &Snapshot| snapshot.groups().len();
        let before = model.snapshot();
        assert_eq!(count(&before), 2);
        assert_eq!((before.group_of(1), before.group_of(2)), (Some(1), None));
        model.handle(changes(vec![Change::Removed("b".into(), None)]));
        assert_eq!(
            groups(&model.snapshot()),
            shown(&[("Tiny (0 - 16 KB)", &["a"])])
        );
        model.handle(changes(vec![Change::Added(Entry::file("c", 2 << 20))]));
        let after = model.snapshot();
        assert_eq!(
            groups(&after),
            shown(&[
                ("Tiny (0 - 16 KB)", &["a"]),
                ("Medium (1 - 128 MB)", &["c"])
            ])
        );
        assert_eq!(count(&after.without_rows()), 0);
        model.handle(Message::View(ViewOptions::default()));
        assert_eq!(count(&model.snapshot()), 0);
    }

    #[test]
    fn a_held_item_stays_in_its_group() {
        let mut model = filled(
            vec![Entry::file("a", 1), Entry::file("z", 1)],
            grouped(GroupBy::Name, false, Sort::default()),
        );
        let slot = model.snapshot().slot(0).unwrap();
        model.handle(Message::Hold(slot));
        model.handle(changes(vec![renamed("a", Entry::file("zz", 1))]));
        let of = |model: &mut Model| groups(&model.snapshot());
        let held = shown(&[("A \u{2013} H", &["zz"]), ("Q \u{2013} Z", &["z"])]);
        assert_eq!(of(&mut model), held);
        model.handle(Message::Release);
        assert_eq!(of(&mut model), shown(&[("Q \u{2013} Z", &["z", "zz"])]));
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
    fn a_new_type_is_told_at_once_unless_that_is_much_work() {
        let mut model = filled(vec![Entry::file("a.zip", 1)], view(SortBy::Name));
        let mut told = |name: &str, took: Duration| {
            model.publish_took = took;
            model.handle(Message::TypeNames(vec![("zip".into(), name.into())]))
        };
        assert_eq!(told("Compressed folder", Duration::ZERO), Urgency::Now);
        assert_eq!(told("Compressed folder", Duration::ZERO), Urgency::None);
        assert_eq!(told("Archive", QUICK_PUBLISH), Urgency::Soon);
    }

    #[test]
    fn names_of_types_do_not_pile_up() {
        let types = TypeNames::default();
        let learn = |extension: String, name: &str| {
            assert!(types.learn(0, &[(extension.into(), name.into())]));
        };
        for day in 0..3 * MOST_TYPE_NAMES {
            learn(format!("log{day}"), "Log");
            assert!(types.0.lock().names.len() <= MOST_TYPE_NAMES);
        }
        assert!(
            types
                .get(&format!("log{}", 3 * MOST_TYPE_NAMES - 1))
                .is_some()
        );
        learn("long".into(), &"x".repeat(LONGEST_TYPE_NAME));
        assert_eq!(types.get("long"), None);
        types.forget();
        assert_eq!(types.0.lock().names.capacity(), 0);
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
        model.handle(changes(vec![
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

    fn sizes(snapshot: &Snapshot) -> Vec<(String, u64)> {
        let rows = snapshot.rows(0..usize::MAX);
        rows.map(|r| (r.name.display().into_owned(), r.size.unwrap_or(0)))
            .collect()
    }

    #[test]
    fn changes_show_while_the_folder_loads_and_win() {
        let mut model = model(ViewOptions::default());
        model.handle(Message::Batch(
            1,
            vec![Entry::file("a", 1), Entry::file("gone", 1)],
        ));
        let new = |name: &str| Change::Added(Entry::file(name, 2));
        model.handle(changes(vec![
            new("b"),
            Change::Removed("gone".into(), None),
            Change::Removed("not listed yet".into(), None),
            renamed("old", Entry::file("new", 2)),
        ]));
        assert_eq!(names(&model.snapshot()), ["a", "b", "new"]);
        // The listing had read these before that.
        let old = ["b", "gone", "not listed yet", "old", "new", "c"];
        model.handle(Message::Batch(1, old.map(|n| Entry::file(n, 1)).into()));
        model.handle(Message::Finished(1, Ok(false)));
        let expected = [("a", 1), ("b", 2), ("c", 1), ("new", 2)];
        assert_eq!(
            sizes(&model.snapshot()),
            expected.map(|(n, s)| (n.into(), s))
        );

        // Reading it again is no different.
        model.handle(Message::Started(2, Start::Again));
        model.handle(changes(vec![new("d"), Change::Removed("a".into(), None)]));
        assert_eq!(names(&model.snapshot()), ["b", "c", "d", "new"]);
        model.handle(Message::Batch(
            2,
            ["a", "b", "c"].map(|n| Entry::file(n, 1)).into(),
        ));
        model.handle(Message::Finished(2, Ok(false)));
        assert_eq!(names(&model.snapshot()), ["b", "c", "d"]);
        // The next listing began after the changes, so it knows better.
        model.handle(Message::Started(3, Start::Again));
        model.handle(Message::Batch(3, vec![Entry::file("a", 5)]));
        model.handle(Message::Finished(3, Ok(false)));
        assert_eq!(names(&model.snapshot()), ["a"]);
    }

    #[test]
    fn a_name_that_is_listed_twice_is_one_item() {
        let mut model = model(ViewOptions::default());
        model.handle(Message::Batch(
            1,
            vec![Entry::file("a", 1), Entry::file("b", 1)],
        ));
        let snapshot = model.snapshot();
        let slots = [snapshot.slot(0), snapshot.slot(1)];
        model.handle(Message::Batch(
            1,
            vec![Entry::file("a", 7), Entry::file("b", 7)],
        ));
        model.handle(changes(vec![renamed("b", Entry::file("c", 9))]));
        model.handle(Message::Finished(1, Ok(false)));
        let snapshot = model.snapshot();
        assert_eq!(sizes(&snapshot), [("a".into(), 7), ("c".into(), 9)]);
        assert_eq!(
            [snapshot.slot(0), snapshot.slot(1)],
            slots,
            "the first ones may be selected"
        );
    }

    #[test]
    fn the_rest_of_a_large_folder() {
        let mut model = model(ViewOptions::default());
        let files = |names: &[&str]| names.iter().map(|&n| Entry::file(n, 1)).collect();
        model.handle(Message::Batch(1, files(&["a", "b"])));
        model.handle(Message::Finished(1, Ok(true)));
        assert_eq!(model.snapshot().state(), &LoadState::Partial);
        // Uploaded meanwhile. It may or may not be in the part that comes, and if it is, it may be out of date.
        model.handle(changes(vec![Change::Added(Entry::file("d", 2))]));
        model.handle(Message::Started(2, Start::More));
        assert_eq!(model.snapshot().state(), &LoadState::Loading);
        model.handle(Message::Batch(2, files(&["c", "d"])));
        model.handle(Message::Finished(2, Ok(false)));
        let snapshot = model.snapshot();
        assert_eq!(snapshot.state(), &LoadState::Done);
        let expected = [("a", 1), ("b", 1), ("c", 1), ("d", 2)];
        assert_eq!(sizes(&snapshot), expected.map(|(n, s)| (n.into(), s)));
    }

    #[test]
    fn saving_through_another_file_keeps_the_item() {
        let mut model = filled(
            ["a", "doc", "z"].map(|n| Entry::file(n, 1)).into(),
            ViewOptions::default(),
        );
        let doc = model.snapshot().slot(1);
        let save = || vec![renamed("doc.tmp", Entry::file("doc", 5))];
        // The new file may have shown for a moment, or not.
        model.handle(Message::Noticed(save()));
        model.handle(Message::Noticed(vec![Change::Added(Entry::file(
            "doc.tmp", 6,
        ))]));
        model.handle(Message::Noticed(save()));
        let snapshot = model.snapshot();
        assert_eq!(
            sizes(&snapshot),
            [("a".into(), 1), ("doc".into(), 5), ("z".into(), 1)]
        );
        assert_eq!(snapshot.slot(1), doc);
        // When we do it ourselves it is what it says: the item moved, and what was there is gone.
        let a = snapshot.slot(0);
        model.handle(changes(vec![renamed("a", Entry::file("doc", 1))]));
        assert_eq!(
            model.snapshot().slots(),
            [a.unwrap(), snapshot.slot(2).unwrap()]
        );
    }

    #[test]
    fn a_file_and_a_folder_with_one_name() {
        let both = || vec![Entry::file("a", 1), Entry::folder("a"), Entry::file("b", 1)];
        let mut s3 = Model::new(
            Location::parse("s3://bucket/").unwrap(),
            Arc::new(NaturalKeyer),
            ViewOptions::default(),
            false,
        );
        s3.handle(Message::Started(1, Start::New));
        s3.handle(Message::Batch(1, both()));
        // During the listing, so that what it says about the file is out of date, but not about the folder.
        s3.handle(changes(vec![Change::Modified(Entry::file("a", 2))]));
        s3.handle(Message::Batch(1, vec![Entry::file("a", 3)]));
        s3.handle(Message::Finished(1, Ok(false)));
        let before = s3.snapshot();
        let kinds = |s: &Snapshot| s.rows(0..9).map(|r| (r.kind, r.size)).collect::<Vec<_>>();
        let file = |size| (Kind::File, Some(size));
        assert_eq!(kinds(&before), [(Kind::Folder, None), file(2), file(1)]);
        s3.handle(Message::Started(2, Start::Again));
        s3.handle(Message::Batch(2, both()));
        s3.handle(Message::Finished(2, Ok(false)));
        assert_eq!(s3.snapshot().slots(), before.slots());
        s3.handle(changes(vec![Change::Removed("a".into(), Some(Kind::File))]));
        assert_eq!(kinds(&s3.snapshot()), [(Kind::Folder, None), file(1)]);
        s3.handle(changes(vec![renamed("b", Entry::file("a", 4))]));
        assert_eq!(kinds(&s3.snapshot()), [(Kind::Folder, None), file(4)]);
        s3.handle(changes(vec![Change::Removed("a".into(), None)]));
        assert!(s3.snapshot().is_empty());

        // On a disk, the folder took the place of the file.
        let mut disk = filled(vec![Entry::file("a", 1)], ViewOptions::default());
        disk.handle(changes(vec![Change::Added(Entry::folder("a"))]));
        assert_eq!(kinds(&disk.snapshot()), [(Kind::Folder, None)]);
    }

    #[test]
    fn a_held_item_keeps_its_place_until_released() {
        let mut model = filled(
            ["a", "b", "c", "d"].map(|n| Entry::file(n, 1)).into(),
            ViewOptions::default(),
        );
        let slot = model.snapshot().slot(1).unwrap();
        model.handle(Message::Hold(slot));
        let rename = |from: &str, to: &str| changes(vec![renamed(from, Entry::file(to, 1))]);
        model.handle(rename("b", "z"));
        model.handle(rename("z", "zz")); // found by its current name
        assert_eq!(names(&model.snapshot()), ["a", "zz", "c", "d"]);
        model.handle(changes(vec![
            Change::Added(Entry::file("b", 9)),
            Change::Removed("d".into(), None),
        ]));
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot).len(), 4);
        assert_eq!(snapshot.row_of(slot).map(|r| r == 1 || r == 2), Some(true));
        // The watcher makes us read the folder again. That is no reason for a row to jump.
        model.handle(Message::Started(2, Start::Again));
        model.handle(Message::Batch(
            2,
            ["a", "b", "c", "zz"].map(|n| Entry::file(n, 1)).into(),
        ));
        model.handle(Message::Finished(2, Ok(false)));
        assert_eq!(model.snapshot().row_of(slot), snapshot.row_of(slot));
        model.handle(Message::Release);
        let snapshot = model.snapshot();
        assert_eq!(names(&snapshot), ["a", "b", "c", "zz"]);
        assert_eq!(snapshot.row_of(slot), Some(3));
    }

    #[test]
    fn a_held_item_stays_although_the_filter_would_hide_it() {
        let filter = |text: &str| ViewOptions {
            filter: text.into(),
            ..Default::default()
        };
        let mut model = filled(
            ["ab", "ac", "b"].map(|n| Entry::file(n, 1)).into(),
            filter("a"),
        );
        let slot = model.snapshot().slot(0).unwrap();
        model.handle(Message::Hold(slot));
        model.handle(changes(vec![renamed("ab", Entry::file("x", 1))]));
        assert_eq!(names(&model.snapshot()), ["x", "ac"]);
        // Another filter is about the names as they are.
        model.handle(Message::View(filter("b")));
        assert_eq!(names(&model.snapshot()), ["b"]);
        model.handle(Message::View(filter("")));
        assert_eq!(names(&model.snapshot()), ["ac", "b", "x"]);
    }

    #[test]
    fn search_results_from_many_folders() {
        let mut model = Model::new(
            Location::parse(r"C:\x").unwrap(),
            Arc::new(NaturalKeyer),
            view(SortBy::Arrival),
            true,
        );
        let at = |path: &str| Arc::new(Location::parse(path).unwrap());
        let (one, ten, two) = (at(r"C:\x\1"), at(r"C:\x\10"), at(r"C:\x\2"));
        model.handle(Message::Started(0, Start::New));
        let hits = |names: &[&str]| names.iter().map(|&n| Entry::file(n, 1)).collect();
        model.handle(Message::Found(ten.clone(), hits(&["index.js", "b"])));
        model.handle(Message::Found(one.clone(), hits(&["index.js"])));
        model.handle(Message::Found(two.clone(), hits(&["index.js", "a"])));
        model.handle(Message::Found(at(r"c:\X\10"), hits(&["c"])));
        model.handle(Message::Finished(0, Ok(false)));
        let places = |s: &Snapshot| {
            let rows = s.slots().iter().map(|&slot| s.location_of(slot).unwrap());
            rows.map(|at| at.to_string()[5..].to_owned())
                .collect::<Vec<_>>()
        };
        let found = [
            r"10\index.js",
            r"10\b",
            r"1\index.js",
            r"2\index.js",
            r"2\a",
            r"10\c",
        ];
        assert_eq!(places(&model.snapshot()), found);
        model.handle(Message::View(view(SortBy::Folder)));
        let by_folder = [
            r"1\index.js",
            r"2\a",
            r"2\index.js",
            r"10\b",
            r"10\c",
            r"10\index.js",
        ];
        assert_eq!(places(&model.snapshot()), by_folder);

        // Changes are for the row in the folder they happened in, and nobody looked for what is new there.
        let mut change = |folder: Option<&Location>, change| {
            model.handle(Message::Changes(folder.cloned(), vec![change]));
            places(&model.snapshot())
        };
        let gone = || Change::Removed("index.js".into(), None);
        assert_eq!(change(None, gone()), by_folder);
        assert_eq!(change(Some(&at(r"C:\y")), gone()), by_folder);
        assert_eq!(
            change(Some(&one), Change::Added(Entry::file("new", 1))),
            by_folder
        );
        assert_eq!(
            change(Some(&two), gone()),
            by_folder
                .map(str::to_owned)
                .into_iter()
                .filter(|p| p != r"2\index.js")
                .collect::<Vec<_>>()
        );
        let now = change(Some(&ten), renamed("index.js", Entry::file("a.js", 1)));
        assert_eq!(now, [r"1\index.js", r"2\a", r"10\a.js", r"10\b", r"10\c"]);
    }

    /// Bex renames a result while the search still reads, which then finds the new name on the disk.
    #[test]
    fn a_renamed_result_is_not_found_a_second_time() {
        let mut model = Model::new(
            Location::parse(r"C:\x").unwrap(),
            Arc::new(NaturalKeyer),
            view(SortBy::Arrival),
            true,
        );
        let at = |path: &str| Arc::new(Location::parse(path).unwrap());
        let (one, two) = (at(r"C:\x\1"), at(r"C:\x\2"));
        model.handle(Message::Started(0, Start::New));
        for place in [&one, &two] {
            model.handle(Message::Found(place.clone(), vec![Entry::file("a", 1)]));
        }
        let slot = model.snapshot().slot(0).unwrap();
        model.handle(Message::Hold(slot)); // as while its name is edited
        let change = renamed("a", Entry::file("b", 1));
        model.handle(Message::Changes(Some((*one).clone()), vec![change]));
        model.handle(Message::Found(one.clone(), vec![Entry::file("b", 7)]));
        // In another folder it is another file.
        model.handle(Message::Found(two, vec![Entry::file("b", 3)]));
        let found = [("b".to_owned(), 7), ("a".into(), 1), ("b".into(), 3)];
        assert_eq!(sizes(&model.snapshot()), found);
        assert_eq!(model.snapshot().slot(0), Some(slot), "it may be selected");
        // Once it is gone, the name is found like any other.
        let gone = Change::Removed("b".into(), None);
        model.handle(Message::Changes(Some((*one).clone()), vec![gone]));
        model.handle(Message::Found(one, vec![Entry::file("b", 9)]));
        assert_eq!(model.snapshot().len(), 3);
    }

    #[test]
    fn storage_classes_sort_by_name() {
        let class = |name: &str, class: Option<&str>| Entry {
            extra: class.map(|class| {
                Arc::new(crate::entry::Extra {
                    storage_class: Some(class.into()),
                    ..Default::default()
                })
            }),
            ..Entry::file(name, 1)
        };
        let items = vec![
            class("a", Some("STANDARD")),
            class("b", None),
            class("c", Some("GLACIER")),
            class("d", Some("STANDARD")),
        ];
        let mut model = filled(items, view(SortBy::StorageClass));
        assert_eq!(names(&model.snapshot()), ["c", "a", "d", "b"]);
        let sort = Sort::new(SortBy::StorageClass).reversed();
        model.handle(Message::View(ViewOptions {
            sort,
            ..Default::default()
        }));
        assert_eq!(names(&model.snapshot()), ["a", "d", "c", "b"]);
    }

    /// An archive that is unpacked into the open folder, or a batch rename: many changes, one at a time.
    #[test]
    fn fifty_thousand_changes_in_no_time() {
        let mut model = filled(Vec::new(), ViewOptions::default());
        let name = |i: usize| format!("file {}", i * 7919 % 50_000);
        let start = Instant::now();
        for i in 0..50_000 {
            model.handle(changes(vec![Change::Added(Entry::file(&*name(i), 1))]));
        }
        assert_eq!(model.snapshot().len(), 50_000);
        for i in 0..50_000 {
            let to = Entry::file(&*format!("new {i}"), 1);
            model.handle(changes(vec![renamed(&name(i), to)]));
        }
        assert_eq!(
            model.snapshot().row(49_999).unwrap().name,
            "new 49999".into()
        );
        for i in 0..50_000 {
            let gone = Change::Removed(format!("new {i}").as_str().into(), None);
            model.handle(changes(vec![gone]));
        }
        assert!(model.snapshot().is_empty());
        let took = start.elapsed();
        // 0.3 s on the machine this was written on. It was 20 s when every new item was compared with every other.
        assert!(took < Duration::from_secs(5), "{took:?}");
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

        model.handle(Message::Started(2, Start::Again));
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
        model.handle(Message::Finished(2, Ok(false)));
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
        let bare = snapshot.without_rows();
        assert_eq!((bare.state(), bare.len()), (snapshot.state(), 0));
        assert!(bare.item(snapshot.slot(0).unwrap()).is_none());
        model.handle(Message::Started(2, Start::Again));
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
            created: Time::from_filetime(3 - modified),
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
        /// Starts to read the folder again, and the next `Finish` ends it. Everything but every fifth item from
        /// `drop` on is still there, and `add` is new.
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
            2 => Just(Step::Finish),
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
            Just(SortBy::Created),
            Just(SortBy::Size),
            Just(SortBy::Type),
            Just(SortBy::Folder),
        ];
        let filter = prop_oneof![
            3 => Just(""), 1 => Just("a"), 1 => Just("e"), 1 => Just("b 1"), 1 => Just("*b"),
        ];
        // The entries are from the first 60 steps after 1601, so some borders have to be there.
        let days = Days::new(
            Date {
                year: 1601,
                month: 1,
                day: 1,
            },
            0,
            |date| Time::from_filetime(i64::from(date.day + date.month)),
        );
        let group = prop_oneof![
            Just(GroupBy::Name),
            Just(GroupBy::Modified(days)),
            Just(GroupBy::Type),
            Just(GroupBy::Size),
        ];
        let group = (group, any::<bool>()).prop_map(|(by, descending)| Grouping { by, descending });
        let group = proptest::option::of(group);
        (by, any::<[bool; 4]>(), filter, group).prop_map(
            |(by, [descending, folders_first, hidden, protected], filter, group)| ViewOptions {
                group,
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
                Change::Removed(name, _) => _ = self.0.remove(&name),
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
                let name = e.name.display().to_lowercase().replace('é', "e");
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
                    SortBy::Modified => a.modified.cmp(&b.modified),
                    SortBy::Created => a.created.cmp(&b.created),
                    SortBy::Folder | SortBy::Arrival | SortBy::StorageClass => Ordering::Equal,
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
            let grouped = |(e, size): &(Entry, Option<u64>)| {
                let grouping = view.group?;
                let group = match grouping.by {
                    GroupBy::Name => {
                        let letters = Letters::new(|text| key(text));
                        (letters.group(&key(&e.name.display())), Vec::new())
                    }
                    GroupBy::Modified(_) => (grouping.by.of_time(e.modified), Vec::new()),
                    GroupBy::Type => (0, key(&type_text(e))),
                    GroupBy::Size => (of_size(size.filter(|_| e.kind == Kind::File)), Vec::new()),
                };
                Some(group)
            };
            rows.sort_by(|a, b| match view.group {
                Some(Grouping {
                    descending: true, ..
                }) => grouped(b).cmp(&grouped(a)),
                _ => grouped(a).cmp(&grouped(b)),
            });
            rows.iter()
                .map(|(e, _)| e.name.display().into_owned())
                .collect()
        }
    }

    /// Names a change was about.
    fn mentioned(change: &Change) -> Vec<Name> {
        match change {
            Change::Added(entry) | Change::Modified(entry) => vec![entry.name.clone()],
            Change::Removed(name, _) => vec![name.clone()],
            Change::Renamed { from, to } => vec![from.clone(), to.name.clone()],
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 3000, ..Default::default() })]
        #[test]
        fn same_order_as_sorting_from_scratch(start in options(), steps in proptest::collection::vec(step(), 1..50)) {
            let mut model = model(start.clone());
            let mut view = start;
            let mut folder = Folder::default();
            let mut loading = true;
            // What the listing found that reads the folder again.
            let mut again: Option<Folder> = None;
            let mut touched = HashSet::new();
            let mut held = HashSet::new();
            let mut last = model.snapshot();
            // One item, by slot and by the name it should have.
            let mut watched: Option<(Slot, Name)> = None;

            let end = [Step::Finish, Step::Publish, Step::Release, Step::Publish];
            for step in steps.into_iter().chain(end) {
                let change = match step {
                    Step::Batch(batch) => {
                        if loading {
                            model.handle(Message::Batch(1, batch.clone()));
                            let news = batch.into_iter().filter(|e| !touched.contains(&e.name));
                            news.for_each(|e| folder.put(e));
                        }
                        None
                    }
                    Step::Finish => {
                        if std::mem::take(&mut loading) || again.is_some() {
                            model.handle(Message::Finished(1, Ok(false)));
                        }
                        if let Some(now) = again.take() {
                            let ours = std::mem::take(&mut folder.0);
                            folder.0.extend(now.0.into_iter().filter(|(name, _)| !touched.contains(name)));
                            folder.0.extend(ours.into_iter().filter(|(name, _)| touched.contains(name)));
                            watched = watched.filter(|(_, name)| folder.0.contains_key(name));
                        }
                        touched.clear();
                        None
                    }
                    Step::Add(entry) => Some(Change::Added(entry)),
                    Step::Remove(at) => folder.pick(at).map(|name| Change::Removed(name, None)),
                    Step::Rename(at, to) => folder.pick(at).map(|from| {
                        // Renaming does not turn a file into a folder.
                        let is_folder = from.display().starts_with(|c: char| c.is_ascii_uppercase());
                        let name = format!("{}{}", if is_folder { "A" } else { "a" }, to.name.display());
                        let to = item(&name, to.size, to.modified.filetime(), to.attrs.bits());
                        Change::Renamed { from, to }
                    }),
                    Step::Refresh { drop, add } => {
                        if !loading {
                            let mut now = Folder::default();
                            let kept = folder.0.values().enumerate().filter(|(at, _)| at % 5 != drop);
                            now.0.extend(kept.map(|(_, v)| (v.0.name.clone(), v.clone())));
                            add.into_iter().for_each(|e| now.put(e));
                            // A folder that was there all the time keeps its counted size, also if it is in `add`.
                            for (name, (entry, size)) in &mut now.0 {
                                if entry.kind.is_container() { *size = folder.0.get(name).and_then(|v| v.1) }
                            }
                            touched.clear();
                            model.handle(Message::Started(1, Start::Again));
                            model.handle(Message::Batch(1, now.0.values().rev().map(|v| v.0.clone()).collect()));
                            again = Some(now);
                        }
                        None
                    }
                    Step::View(next) => {
                        if next.sort != view.sort || next.filter != view.filter { held.clear() }
                        view = next.clone();
                        model.handle(Message::View(next));
                        None
                    }
                    Step::Hold(at) => {
                        if let Some(slot) = at.checked_rem(last.len()).and_then(|row| last.slot(row)) {
                            model.handle(Message::Hold(slot));
                            held.insert(slot);
                        }
                        None
                    }
                    Step::Release => {
                        model.handle(Message::Release);
                        held.clear();
                        None
                    }
                    Step::FolderSize(at, size) => {
                        // Uses the slot of an older snapshot, as a folder counter does. Only the model knows its name now.
                        if !loading && again.is_none()
                            && let Some(slot) = at.checked_rem(last.len()).and_then(|row| last.slot(row))
                        {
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
                        // While it loads, a name can be there twice. That is only cleaned up at the end.
                        if !loading || last.total() == folder.0.len() {
                            prop_assert_eq!(last.total(), folder.0.len());
                            let (got, want) = (names(&last), folder.rows(&view));
                            if held.is_empty() {
                                prop_assert_eq!(got, want, "{:?}", view);
                            } else {
                                // Held rows are out of place on purpose, and stay in view, but no row may be missing.
                                let extra = last.rows(0..usize::MAX).filter(|r| !want.contains(&r.name.display().into_owned()));
                                prop_assert!(extra.into_iter().all(|r| held.contains(&r.slot)), "{:?} for {:?}", got, want);
                                prop_assert!(want.iter().all(|name| got.contains(name)), "{:?} for {:?}", got, want);
                            }
                        }
                        if !loading {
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
                model.handle(changes(vec![change.clone()]));
                if loading || again.is_some() {
                    touched.extend(mentioned(&change));
                }
                watched = match (watched, &change) {
                    (Some((_, name)), Change::Removed(gone, _)) if name == *gone => None,
                    (Some((slot, name)), Change::Renamed { from, to }) if name == *from => Some((slot, to.name.clone())),
                    (Some((_, name)), Change::Renamed { to, .. }) if name == to.name => None, // was replaced
                    (watched, _) => watched,
                };
                folder.apply(change);
            }
        }

        #[test]
        fn held_rows_do_not_move(
            items in proptest::collection::vec(entry(), 1..12), view in options(), arrival in any::<bool>(),
            at in any::<usize>(), to in entry(),
        ) {
            let mut view = view;
            if arrival { view.sort.by = SortBy::Arrival }
            let mut model = filled(items, view);
            let before = model.snapshot();
            let Some(item_before) = at.checked_rem(before.len()).and_then(|row| before.row(row)) else { return Ok(()) };
            let first = if item_before.kind.is_container() { "A" } else { "a" };
            let to = item(&format!("{first}{}", to.name.display()), to.size, to.modified.filetime(), 0);
            let replaced = before.rows(0..99).find(|r| r.name == to.name.as_ref() && r.slot != item_before.slot);
            model.handle(Message::Hold(item_before.slot));
            model.handle(changes(vec![Change::Renamed { from: item_before.name.to_name(), to: to.clone() }]));
            let after = model.snapshot();
            let mut want = before.slots().to_vec();
            want.retain(|&slot| Some(slot) != replaced.map(|r| r.slot));
            prop_assert_eq!(after.slots(), want);
            prop_assert_eq!(after.item(item_before.slot).unwrap().name, to.name.as_ref());
        }
    }
}
