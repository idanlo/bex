//! What the first window shows, read while GPUI is still starting.
//!
//! The first frame of a window takes tens of milliseconds, and nothing that arrives meanwhile is drawn before the
//! second one. So the folder and the drives are asked for on the thread that reads the settings, long before there is
//! a tab, and the tab finds them ready.

use std::pin::pin;

use bex_core::{Location, dir::DirEngine, path::LocalPath};
use bex_platform::{Drive, KnownFolder, Services};
use bex_settings::{FolderViews, Settings};
use futures::{StreamExt as _, channel::oneshot, future::select};
use gpui::{App, Global};

use crate::{
    listing::{Opened, Wake},
    tab::options_for,
};

/// The known folders and the drives.
pub(crate) type Found = (Vec<(KnownFolder, LocalPath)>, Vec<Drive>);

/// A folder that is already being read, and the drives that are already asked for. [`Ahead::hand_over`] gives them to the
/// Files tab, before [`init`](crate::init).
#[derive(Default)]
pub struct Ahead {
    folder: Option<Opened>,
    places: Option<oneshot::Receiver<Found>>,
}

/// Asks Windows for the drives and known folders. Blocks: the first question loads parts of the shell.
pub(crate) fn find_places(platform: &Services) -> Found {
    let places = &platform.places;
    let known = KnownFolder::ALL
        .into_iter()
        .filter_map(|which| Some((which, places.known_folder(which)?)))
        .collect();
    (known, places.drives())
}

impl Ahead {
    /// Starts reading `folder`, if it is on a disk. Any thread, and quick: a thread of its own reads.
    ///
    /// What it returns besides asks for the drives. Run it on the same thread, after passing the first on.
    pub fn start(
        platform: &Services,
        dirs: &DirEngine,
        settings: &Settings,
        views: &FolderViews,
        folder: Option<&Location>,
    ) -> (Self, impl FnOnce() + Send + use<>) {
        let on_disk = folder.filter(|folder| matches!(folder, Location::Local(_)));
        let folder = on_disk.map(|folder| {
            // The tab corrects it if it thinks otherwise, as it does for Downloads.
            let view = views.get(folder).cloned().unwrap_or_default();
            let options = options_for(&view, None, settings, &*platform.format);
            Opened::start(folder, options, dirs, &*platform.watcher)
        });
        let (found, places) = oneshot::channel();
        let platform = platform.clone();
        let ahead = Self {
            folder,
            places: Some(places),
        };
        (ahead, move || _ = found.send(find_places(&platform)))
    }

    /// Waits until the folder has its first rows, but not longer than `at_most`.
    pub async fn first_rows(&mut self, at_most: impl Future<Output = ()>) {
        let Some(folder) = &mut self.folder else {
            return;
        };
        let rows = async {
            while !folder.has_answer() {
                match folder.wakes.next().await {
                    // The tab looks at the folder when it takes it over, so it misses nothing.
                    Some(Wake::Snapshot) => {}
                    Some(other) => return folder.wake(other), // that is for the tab
                    None => return,
                }
            }
        };
        select(pin!(rows), pin!(at_most)).await;
    }

    /// Leaves it to [`init`](crate::init) and to the first tab. Without this, they ask for everything themselves.
    pub fn hand_over(self, cx: &mut App) {
        cx.set_global(Waiting(self));
    }
}

struct Waiting(Ahead);

impl Global for Waiting {}

/// The folder that was opened before the window, for the first tab that shows it.
pub(crate) fn take(location: &Location, cx: &mut App) -> Option<Opened> {
    if !cx.has_global::<Waiting>() {
        return None;
    }
    // Whatever the first tab shows, nobody needs it after that.
    let Waiting(ahead) = cx.remove_global();
    ahead
        .folder
        .filter(|opened| opened.dir.location().is_same(location))
}

/// The drives and known folders that were asked for before the window.
pub(crate) fn take_places(cx: &mut App) -> Option<oneshot::Receiver<Found>> {
    if !cx.has_global::<Waiting>() {
        return None;
    }
    cx.global_mut::<Waiting>().0.places.take()
}
