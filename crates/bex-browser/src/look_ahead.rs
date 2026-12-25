//! Reading the selected folder before somebody opens it (ux-spec.md, section 5), so that Enter finds its list ready.
//!
//! It costs nobody anything they didn't ask for: only after a key or a click, one folder at a time, only on the disk
//! that Windows itself keeps running, and nothing is watched before the folder is open. It ends by itself.

use std::{thread, time::Duration};

use bex_core::{
    Entry, Location,
    backend::Backends,
    dir::{DirEngine, LoadState},
    entry::{Attrs, Kind},
};
use bex_platform::{DriveKind, KnownFolder};
use futures::channel::oneshot;
use gpui::{App, Context, Task};

use crate::{
    kept,
    listing::Opened,
    places::Places,
    shared::Shared,
    tab::{FilesTab, folder_view, view_options},
};

/// A folder has to stay selected for this long. A key that is held down comes every 30 ms.
const REST: Duration = Duration::from_millis(100);
/// How often it is looked whether the folder is too large, while it is read.
const LOOK: Duration = Duration::from_millis(50);
/// After this many looks nobody waits for it any more: 5 seconds.
const LOOKS: usize = 100;

/// The one folder that is read ahead, and what leads to it.
#[derive(Default)]
pub(crate) struct LookAhead {
    folder: Option<Opened>,
    /// Waits for the selection to rest, and then for the folder to be read.
    task: Option<Task<()>>,
    /// The number of a list whose folders turned out to be on another disk.
    not_in: Option<u64>,
}

impl LookAhead {
    /// The folder, for whoever opens something now.
    pub fn take(&mut self) -> Option<Opened> {
        self.task = None;
        self.folder.take()
    }

    #[cfg(test)]
    pub fn folder(&self) -> Option<&Opened> {
        self.folder.as_ref()
    }

    #[cfg(test)]
    pub fn is_waiting(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.is_ready())
    }
}

/// Whether a place is on the disk that the person's own folders are on. Windows works on that one all the time, so it is
/// awake. Another one may have to start turning, which takes seconds and can be heard. Everything else that isn't a
/// disk of this PC is out anyway: servers, sticks, discs.
fn is_awake(place: &Location, places: &Places) -> bool {
    let (Some(path), Some(profile)) = (place.local(), places.known(KnownFolder::Profile)) else {
        return false;
    };
    let root = path.root();
    root.is_same(&profile.root())
        && places
            .drives()
            .iter()
            .any(|info| info.drive.root.is_same(&root) && info.drive.kind == DriveKind::Fixed)
}

/// An ordinary folder, with its content behind it. A link can lead to a server, and a folder of a cloud drive asks that
/// for its content.
fn is_plain(entry: &Entry) -> bool {
    entry.kind == Kind::Folder
        && entry.attrs.can_read_unasked()
        && !entry
            .attrs
            .intersects(Attrs::REPARSE_POINT | Attrs::LINK | Attrs::JUNCTION | Attrs::CLOUD)
}

/// Whether a folder is on the volume that its letter stands for, and not behind a link further up. Blocks.
fn is_on_its_drive(place: &Location, backends: &Backends) -> bool {
    let root = place.local().map(|path| Location::Local(path.root()));
    let (Some(root), Ok(backend)) = (root, backends.for_location(place)) else {
        return false;
    };
    backend.volume(place) == backend.volume(&root)
}

impl FilesTab {
    /// The person has selected something. If it is one folder, and stays that for a moment, it is read.
    pub(crate) fn look_ahead_soon(&mut self, cx: &mut Context<Self>) {
        self.drop_look_ahead(cx);
        let Some((number, place)) = self.folder_to_read(cx) else {
            return;
        };
        self.look_ahead.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let backends = this.update(cx, |_, cx| Shared::of(cx).services.backends.clone());
            let Ok(backends) = backends else {
                return;
            };
            let (answer, answered) = oneshot::channel();
            let at = place.clone();
            let asks = thread::Builder::new().name("bex-look-ahead".into());
            if let Err(error) = asks.spawn(move || answer.send(is_on_its_drive(&at, &backends))) {
                return log::debug!("nothing is read ahead: {error}");
            }
            let here = answered.await.unwrap_or(false);
            let started = this.update(cx, |tab, cx| {
                if !here {
                    tab.look_ahead.not_in = Some(number);
                    return false;
                }
                let options = view_options(&folder_view(&place, cx), None, cx);
                let dirs: &DirEngine = &Shared::of(cx).services.dirs;
                tab.look_ahead.folder = Some(Opened::unwatched(&place, options, dirs));
                true
            });
            if !started.unwrap_or(false) {
                return;
            }
            for look in 1..=LOOKS {
                cx.background_executor().timer(LOOK).await;
                let goes_on = this.update(cx, |tab, cx| tab.goes_on_reading(look == LOOKS, cx));
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Whether the folder that is read ahead still has to be looked after. It goes if it has more items than would be
    /// kept, or takes too long.
    fn goes_on_reading(&mut self, last: bool, cx: &mut Context<Self>) -> bool {
        let Some(opened) = &self.look_ahead.folder else {
            return false;
        };
        let now = opened.dir.snapshot();
        let goes_on = matches!(now.state(), LoadState::Loading);
        if now.total() > kept::ITEMS || (goes_on && last) {
            if let Some(opened) = self.look_ahead.folder.take() {
                opened.discard(cx);
            }
            return false;
        }
        goes_on
    }

    /// The folder that would be read ahead, with the number of the list it is in.
    fn folder_to_read(&self, cx: &App) -> Option<(u64, Location)> {
        let listing = self.ready().filter(|listing| listing.tally.is_none())?;
        if !self.active || listing.selection.len() != 1 || listing.has_failed() {
            return None;
        }
        if self.look_ahead.not_in == Some(listing.number) {
            return None;
        }
        // Behind a network. The letter alone doesn't always say it.
        if listing.snapshot.caps().is_none_or(|caps| caps.remote) {
            return None;
        }
        let item = self.neighbour(0)?;
        let selected = listing.selection.selected_rows(&listing.snapshot).next()?;
        let places = Shared::of(cx).places.read(cx);
        let reads = selected.name == item.entry.name.as_ref()
            && is_plain(&item.entry)
            && is_awake(&item.location, places)
            // That one is in memory already.
            && !self.shelf.holds(|kept| *kept.location() == item.location);
        reads.then_some((listing.number, item.location))
    }

    /// Nobody opens it now: something else was selected, or the tab went to the back.
    pub(crate) fn drop_look_ahead(&mut self, cx: &App) {
        if let Some(opened) = self.look_ahead.take() {
            opened.discard(cx);
        }
    }
}
