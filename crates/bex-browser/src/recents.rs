//! What was used last: the files on Home, and the folders in the "Recent" section of the navigation pane.
//!
//! Bex's own come together with what File Explorer lists. Everything here is from memory: no file and no folder is looked
//! at, since it can be on a server that is off.

use std::{cmp::Reverse, collections::HashSet};

use bex_core::{Location, entry::Time, path::LocalPath};
use bex_ops::{About, JobKind};
use bex_settings::{Place, RecentFile, RecentFolder, State};
use gpui::{App, SharedString};

use crate::{elsewhere, extract::opened_folder, icons::IconHandle, shared::Shared};

/// A row of the section.
pub(crate) struct Recent {
    /// Its name, or its whole path when another one before it has the same name. For automation ids.
    pub id: SharedString,
    pub location: Location,
    pub name: SharedString,
    pub icon: IconHandle,
}

/// The files of Bex and of File Explorer, the last one first. Each is there once, with its latest time.
pub(crate) fn files(
    own: &[RecentFile],
    explorer: &[(LocalPath, Time)],
    most: usize,
) -> Vec<Location> {
    let own = own.iter().map(|file| (file.opened, file.file.0.clone()));
    let explorer = explorer.iter().map(|(file, used)| {
        let used = used.unix_seconds().unwrap_or(0);
        (used, Location::Local(file.clone()))
    });
    let mut all: Vec<(i64, Location)> = own.chain(explorer).collect();
    all.sort_by_key(|(used, _)| Reverse(*used));
    let mut seen = HashSet::new();
    all.into_iter()
        .map(|(_, file)| file)
        .filter(|file| seen.insert(file.folder_key()))
        .take(most)
        .collect()
}

/// The folders in the section, from the top down: Bex's own, and below them those that Explorer lists.
pub(crate) fn section(
    own: &[RecentFolder],
    explorer: &[LocalPath],
    hidden: &[Place],
    is_pinned: impl Fn(&Location) -> bool,
) -> Vec<Location> {
    let explorer: Vec<Location> = explorer.iter().cloned().map(Location::Local).collect();
    // One that only keeps its place goes with Explorer's.
    let is_listed = |folder: &&RecentFolder| {
        folder.used > 0 || explorer.iter().any(|at| at.is_same(&folder.folder.0))
    };
    let own = own.iter().filter(is_listed).map(|own| &own.folder.0);
    let is_hidden = |at: &&Location| hidden.iter().any(|place| place.0.is_same(at));
    let mut seen = HashSet::new();
    own.chain(explorer.iter().filter(|at| !is_hidden(at)))
        .filter(|at| !is_pinned(at) && seen.insert(at.folder_key()))
        .take(State::RECENT_FOLDERS_SHOWN)
        .cloned()
        .collect()
}

/// The folders that somebody worked in with a job. Copying does nothing to the folder that it takes from.
pub(crate) fn folders_of(about: About) -> impl Iterator<Item = Location> {
    let from = about.first.filter(|_| about.kind != JobKind::Copy);
    let from = from.and_then(|item| item.parent());
    from.into_iter().chain(about.to)
}

/// Somebody did something in a folder, more than passing through it.
pub(crate) fn worked_in(folder: &Location, cx: &mut App) {
    let counts = match folder {
        // Files from archives and from S3 are opened in a folder of ours.
        Location::Local(path) => {
            !path.is_server() && !path.to_path_buf().starts_with(opened_folder())
        }
        at => elsewhere::takes_files(at),
    };
    if counts {
        let places = Shared::of(cx).places.clone();
        places.update(cx, |places, cx| places.worked_in(folder, cx));
    }
}
