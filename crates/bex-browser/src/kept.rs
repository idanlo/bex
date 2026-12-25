//! The folders a tab has left, for Back, Forward and Up (ux-spec.md, section 5): their lists are shown again at once, and
//! read again behind that.
//!
//! A list on the shelf is memory and nothing else. It has no watcher, no handle and no thread, so it costs nothing while
//! nobody goes back, and it is always out of date until it has been compared with its folder.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use bex_core::{Location, dir::ViewOptions};
use bex_platform::DriveKind;
use bex_settings::FolderView;
use gpui::{App, Context};

use crate::{
    listing::Listing,
    places::{Places, drive_of},
    shared::Shared,
    tab::FilesTab,
};

/// Folders that one tab keeps.
pub(crate) const FOLDERS: usize = 8;
/// Items in all of them together. An item takes about 150 bytes, so this is about 30 MB. A folder with more is not kept.
pub(crate) const ITEMS: usize = 200_000;
/// Items that all tabs of all windows keep together: about 60 MB.
pub(crate) const ITEMS_OF_ALL: usize = 400_000;

/// Tells which folder was left first, also in different tabs.
static LEFT: AtomicU64 = AtomicU64::new(0);

struct OnShelf<T> {
    what: T,
    items: usize,
    left: u64,
}

/// What was left, the oldest first.
pub(crate) struct Shelf<T> {
    kept: Vec<OnShelf<T>>,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self { kept: Vec::new() }
    }
}

impl<T> Shelf<T> {
    /// Puts something on the shelf. Returns what has to go for it: what was left first, or itself if it is too large.
    pub fn put(&mut self, what: T, items: usize) -> Vec<T> {
        if items > ITEMS {
            return vec![what];
        }
        self.kept.push(OnShelf {
            what,
            items,
            left: LEFT.fetch_add(1, Relaxed),
        });
        let mut gone = Vec::new();
        while self.kept.len() > FOLDERS || self.items() > ITEMS {
            gone.extend(self.take_oldest());
        }
        gone
    }

    /// Takes everything out that `which` is true for.
    pub fn take_all(&mut self, mut which: impl FnMut(&T) -> bool) -> Vec<T> {
        let taken = self.kept.extract_if(.., |kept| which(&kept.what));
        taken.map(|kept| kept.what).collect()
    }

    pub fn take_oldest(&mut self) -> Option<T> {
        (!self.kept.is_empty()).then(|| self.kept.remove(0).what)
    }

    /// When the oldest one was left, to compare with other shelves.
    pub fn oldest(&self) -> Option<u64> {
        self.kept.first().map(|kept| kept.left)
    }

    pub fn items(&self) -> usize {
        self.kept.iter().map(|kept| kept.items).sum()
    }

    pub fn holds(&self, which: impl FnMut(&T) -> bool) -> bool {
        self.kept.iter().map(|kept| &kept.what).any(which)
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.kept.iter().map(|kept| &kept.what)
    }
}

/// Whether a list of this place may be shown from memory. Not of S3: what was listed there goes from the screen when
/// the trust in its server is taken back, and a part of a bucket would be read again in many requests.
fn is_kept(place: &Location) -> bool {
    match place {
        Location::Local(_) => true,
        Location::Archive { file, .. } => is_kept(file),
        Location::S3 { .. } | Location::Home | Location::ThisPc => false,
    }
}

/// Whether another disk can be behind the same letter from one moment to the next.
fn is_loose(place: &Location, places: &Places) -> bool {
    drive_of(place).is_some_and(|root| {
        let drives = places.drives().iter();
        let mut here = drives.filter(|info| info.drive.root.is_same(&root));
        !here.any(|info| info.drive.kind == DriveKind::Fixed)
    })
}

/// Drops what was left first in any tab, until all tabs together keep no more than they may.
pub(crate) fn trim(most: usize, cx: &mut App) {
    loop {
        let tabs = Shared::tabs(cx);
        let items: usize = tabs.iter().map(|tab| tab.read(cx).shelf.items()).sum();
        if items <= most {
            return;
        }
        let oldest = tabs
            .iter()
            .filter_map(|tab| Some((tab.read(cx).shelf.oldest()?, tab)))
            .min_by_key(|(left, _)| *left);
        let Some((_, tab)) = oldest else {
            return;
        };
        tab.update(cx, |tab, cx| {
            if let Some(listing) = tab.shelf.take_oldest() {
                listing.discard(cx);
            }
        });
    }
}

impl FilesTab {
    /// Keeps a list that has left the screen, if it is one to come back to.
    pub(crate) fn put_away(&mut self, mut listing: Listing, cx: &mut Context<Self>) {
        if !listing.is_whole() || !is_kept(listing.location()) {
            return listing.discard(cx);
        }
        listing.put_away();
        let place = listing.location().clone();
        let mut gone = self.shelf.take_all(|other| *other.location() == place);
        let items = listing.snapshot.total();
        gone.extend(self.shelf.put(listing, items));
        for listing in gone {
            listing.discard(cx);
        }
        cx.defer(|cx| trim(ITEMS_OF_ALL, cx));
    }

    /// The list of a place that was left, if it would look the same now. The spelling has to be the same too: there are
    /// folders where `a` and `A` are two. Back within the moment in which a filter is still being taken off the list
    /// reads the folder from the start.
    pub(crate) fn take_kept(
        &mut self,
        place: &Location,
        view: &FolderView,
        options: &ViewOptions,
        cx: &App,
    ) -> Option<Listing> {
        let mut found = self.shelf.take_all(|kept| kept.location() == place);
        let listing = found.pop()?;
        let looks_the_same =
            listing.snapshot.view() == options && listing.dir.snapshot().view() == options;
        if listing.view == *view && looks_the_same {
            return Some(listing);
        }
        listing.discard(cx);
        None
    }

    /// Windows has said something about the drives. What was on a stick, a disc or a share with a letter may belong to
    /// another one by now, and nobody may delete a file there because one of that name was on the last stick.
    pub(crate) fn forget_loose_drives(&mut self, cx: &mut Context<Self>) {
        let places = Shared::of(cx).places.read(cx);
        let gone = self
            .shelf
            .take_all(|kept| is_loose(kept.location(), places));
        for listing in gone {
            listing.discard(cx);
        }
    }

    /// The tab is closed.
    pub(crate) fn forget_folders(&mut self, cx: &App) {
        for listing in self.shelf.take_all(|_| true) {
            listing.discard(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_left_first_goes_first() {
        let mut shelf = Shelf::default();
        for folder in 0..FOLDERS {
            assert!(shelf.put(folder, 10).is_empty());
        }
        assert_eq!(shelf.put(FOLDERS, 10), [0], "one folder too many");
        assert_eq!(shelf.items(), FOLDERS * 10);
        let gone = shelf.put(100, ITEMS - 15);
        assert_eq!(gone, (1..FOLDERS).collect::<Vec<_>>(), "too many items");
        assert_eq!(shelf.iter().copied().collect::<Vec<_>>(), [FOLDERS, 100]);
        assert_eq!(shelf.items(), ITEMS - 5);
    }

    #[test]
    fn a_folder_that_is_too_large_costs_no_other_one() {
        let mut shelf = Shelf::default();
        shelf.put("small", 10);
        assert_eq!(shelf.put("large", ITEMS + 1), ["large"]);
        assert_eq!(shelf.items(), 10);
        assert!(shelf.put("just right", ITEMS - 10).is_empty());
    }

    #[test]
    fn shelves_know_who_is_older() {
        let (mut one, mut other) = (Shelf::default(), Shelf::default());
        assert_eq!(one.oldest(), None);
        one.put(1, 1);
        other.put(2, 1);
        assert!(one.oldest() < other.oldest());
        assert_eq!(one.take_oldest(), Some(1));
        one.put(3, 1);
        assert!(one.oldest() > other.oldest());
    }
}
