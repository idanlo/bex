//! Drives, known folders and pins: what Home, This PC and the navigation pane show.

use std::collections::{HashMap, HashSet};

use bex_core::{
    Location,
    backend::Backends,
    entry::Time,
    error::{ErrorKind, Result},
    path::LocalPath,
};
use bex_platform::{
    Drive, DriveKind, IconOf, KnownFolder, OutsidePin, OutsidePins, OutsideRecents, PinSource,
    Registration, VolumeInfo, VolumeProbe,
};
use bex_settings::{Place, perf};
use bex_ui::{IconName, IconSource};
use bex_workbench::settings_rows_changed;
use futures::{
    StreamExt as _,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
};
use gpui::{AppContext as _, Context, Entity, SharedString, Task};

use crate::{
    ahead::{Found, find_places},
    icons::{IconHandle, Icons},
    pins::{self, Outside, Pinned, kept_by, one_list},
    recents::{self, Recent},
    shared::BrowserServices,
};

/// From here on a drive counts as full: its meter turns red.
pub(crate) const NEARLY_FULL: f32 = 0.9;

/// The icon of a drive's tile, in pixels at 100%.
pub(crate) const DRIVE_ICON: f32 = 40.;
/// The icon of a pinned folder's tile.
pub(crate) const PINNED_ICON: f32 = 32.;

/// The drive that a place is on, or its archive. `None` for a share and everything that is not on a disk.
pub(crate) fn drive_of(place: &Location) -> Option<LocalPath> {
    match place {
        Location::Local(path) if !path.is_unc() => Some(path.root()),
        Location::Archive { file, .. } => drive_of(file),
        _ => None,
    }
}

/// A drive with everything that is said about it.
#[derive(Clone)]
pub(crate) struct DriveInfo {
    pub drive: Drive,
    pub location: Location,
    /// "Windows (C:)".
    pub name: SharedString,
    /// "C".
    pub letter: SharedString,
    pub icon: IconHandle,
    pub icon_large: IconHandle,
    pub space: Option<Space>,
}

/// What is said about a drive that isn't connected, where the free space of others is.
pub(crate) const NOT_CONNECTED: &str = "Not connected";

/// How full a drive is.
#[derive(Clone)]
pub(crate) struct Space {
    /// From 0 to 1.
    pub used: f32,
    /// "71 GB free".
    pub free: SharedString,
    /// "71.4 GB free of 476 GB".
    pub free_of: SharedString,
    /// "71.4 GB free of 476 GB, 85% used".
    pub description: SharedString,
}

enum Answer {
    Loaded(Found),
    Volume(LocalPath, Result<VolumeInfo>),
    DrivesChanged,
    Outside(PinSource, Result<Option<OutsidePins>>),
    /// What pinned folders on the disks of this PC turned out to be, by [`Location::folder_key`].
    Looked(Vec<(String, Option<Not>)>),
}

/// Why a pin does not lead to a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Not {
    There,
    AFolder,
    /// On another computer, when somebody opened it.
    Answering,
}

/// One for the process. Observe it to follow.
pub(crate) struct Places {
    services: BrowserServices,
    probe: VolumeProbe,
    icons: Entity<Icons>,
    known: Vec<(KnownFolder, LocalPath)>,
    drives: Vec<DriveInfo>,
    /// How often Windows has said which drives there are.
    arrivals: usize,
    /// The names of drives that were here and are not any more.
    gone: Vec<(LocalPath, SharedString)>,
    pinned: Vec<Pinned>,
    /// They stand in another order than without the person's own.
    is_rearranged: bool,
    /// The section "Recent" of the navigation pane.
    recent: Vec<Recent>,
    recycle_bin: IconHandle,
    outside: [Outside; 2],
    /// Pins that lead to no folder, by [`Location::folder_key`]: seen on a disk of this PC, or when one was opened.
    wrong: HashMap<String, Not>,
    looking: Option<Task<()>>,
    /// There has been a first frame.
    is_drawn: bool,
    /// Physical pixels in one of ours, as far as is known here: these icons are shared by all windows.
    scale: f32,
    /// The icons at the last redraw, to know when one has arrived.
    shown: Vec<IconSource>,
    answers: UnboundedSender<Answer>,
    _receive: Task<()>,
    _changes: Option<Registration>,
}

impl Places {
    /// `asked`: what somebody else has asked Windows for already.
    pub fn new(
        services: &BrowserServices,
        icons: Entity<Icons>,
        asked: Option<oneshot::Receiver<Found>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (answers, mut arrived) = mpsc::unbounded();
        let receive = cx.spawn(async move |this, cx| {
            while let Some(answer) = arrived.next().await {
                if this
                    .update(cx, |places, cx| places.arrived(answer, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let changed = answers.clone();
        let changes = services
            .platform
            .places
            .on_drives_changed(std::sync::Arc::new(move || {
                changed.unbounded_send(Answer::DrivesChanged).ok();
            }))
            .inspect_err(|error| log::debug!("drives are not followed: {error}"))
            .ok();
        cx.observe(&icons, |places: &mut Self, _, cx| {
            let drives = places.drives.iter().flat_map(|d| [&d.icon, &d.icon_large]);
            let pins = places.pinned.iter().flat_map(|p| [&p.icon, &p.icon_large]);
            let recent = places.recent.iter().map(|recent| &recent.icon);
            let icons = drives.chain(pins).chain(recent);
            let icons = icons.chain([&places.recycle_bin]);
            let shown: Vec<IconSource> = icons.map(IconHandle::source).collect();
            if shown != places.shown {
                places.shown = shown;
                cx.notify();
            }
        })
        .detach();
        let mut outside = [PinSource::Explorer, PinSource::Clover].map(Outside::new);
        // Until Explorer has answered, which is after the first frame.
        let last_time = services.state.get();
        let last_time = last_time.explorer_pins.iter();
        outside[0].pins = last_time
            .filter_map(|place| place.0.local())
            .map(|folder| OutsidePin {
                folder: folder.clone(),
                name: None,
                group: None,
            })
            .collect();
        let recycle_bin = icons.update(cx, |icons, _| icons.get(IconOf::RecycleBin, 16));
        let mut places = Self {
            services: services.clone(),
            probe: VolumeProbe::new(services.platform.places.clone()),
            icons,
            known: Vec::new(),
            drives: Vec::new(),
            arrivals: 0,
            gone: Vec::new(),
            pinned: Vec::new(),
            is_rearranged: false,
            recent: Vec::new(),
            recycle_bin,
            outside,
            wrong: HashMap::new(),
            looking: None,
            is_drawn: false,
            scale: 1.,
            shown: Vec::new(),
            answers,
            _receive: receive,
            _changes: changes,
        };
        match asked {
            None => places.load(cx),
            Some(mut asked) => match asked.try_recv() {
                Ok(Some(found)) => places.arrived(Answer::Loaded(found), cx),
                _ => cx
                    .spawn(async move |this, cx| {
                        let found = asked.await;
                        this.update(cx, |places, cx| match found {
                            Ok(found) => places.arrived(Answer::Loaded(found), cx),
                            Err(_) => places.load(cx),
                        })
                        .ok();
                    })
                    .detach(),
            },
        }
        places
    }

    /// Asks Windows for the drives and known folders, on a worker: the first question loads parts of the shell.
    fn load(&mut self, cx: &mut Context<Self>) {
        let (platform, answers) = (self.services.platform.clone(), self.answers.clone());
        cx.background_spawn(async move {
            let found = find_places(&platform);
            answers.unbounded_send(Answer::Loaded(found)).ok();
        })
        .detach();
    }

    fn arrived(&mut self, answer: Answer, cx: &mut Context<Self>) {
        match answer {
            Answer::Loaded((known, drives)) => {
                self.known = known;
                self.arrivals += 1;
                let before = std::mem::take(&mut self.drives);
                for old in &before {
                    let root = &old.drive.root;
                    self.gone.retain(|(gone, _)| gone != root);
                    self.gone.push((root.clone(), old.name.clone()));
                }
                self.gone
                    .retain(|(gone, _)| drives.iter().all(|drive| drive.root != *gone));
                self.drives = drives
                    .into_iter()
                    .map(|drive| {
                        let same = before.iter().find(|old| old.drive == drive).cloned();
                        same.unwrap_or_else(|| self.describe(drive, None, cx))
                    })
                    .collect();
                // A server that did not answer may do so now.
                self.wrong.retain(|_, not| *not != Not::Answering);
                self.pins_changed(cx);
                self.measure();
                self.look_outside(cx);
            }
            Answer::Volume(root, info) => {
                let Some(index) = self.drives.iter().position(|d| d.drive.root == root) else {
                    return;
                };
                match info {
                    Ok(info) => {
                        let drive = self.drives[index].drive.clone();
                        self.drives[index] = self.describe(drive, Some(&info), cx);
                        let drive = &self.drives[index].location;
                        if self.pinned.iter().any(|pin| pin.location.is_same(drive)) {
                            self.pins_changed(cx); // it is called like its drive
                        }
                    }
                    // The name stays, but how much was free on it is old news. A drive that does not answer never
                    // holds up the others.
                    Err(error) => {
                        log::debug!("{}: {error}", root.display());
                        self.drives[index].space = None;
                    }
                }
            }
            Answer::DrivesChanged => return self.load(cx),
            Answer::Outside(of, pins) => {
                if !self.outside_arrived(of, pins, cx) {
                    return;
                }
                self.pins_changed(cx);
                self.look_at_pins(cx);
            }
            Answer::Looked(pins) => {
                let before = self.wrong.clone();
                for (key, not) in pins {
                    match not {
                        Some(not) => _ = self.wrong.insert(key, not),
                        None => _ = self.wrong.remove(&key),
                    }
                }
                if self.wrong == before {
                    return;
                }
                self.pins_changed(cx);
            }
        }
        cx.notify();
    }

    fn describe(
        &self,
        drive: Drive,
        info: Option<&VolumeInfo>,
        cx: &mut Context<Self>,
    ) -> DriveInfo {
        let format = &self.services.platform.format;
        let space = info.filter(|info| info.total > 0).map(|info| {
            let used = 1. - (info.free as f64 / info.total as f64) as f32;
            let free: SharedString = format!("{} free", format.size(info.free)).into();
            let free_of = format!("{free} of {}", format.size(info.total));
            Space {
                used,
                description: format!("{free_of}, {:.0}% used", used * 100.).into(),
                free,
                free_of: free_of.into(),
            }
        });
        let (icon, icon_large) = self.drive_icons(&drive, cx);
        DriveInfo {
            location: Location::Local(drive.root.clone()),
            name: drive.display_name(info).into(),
            letter: drive
                .root
                .drive_letter()
                .map(String::from)
                .unwrap_or_default()
                .into(),
            icon,
            icon_large,
            space,
            drive,
        }
    }

    fn drive_icons(&self, drive: &Drive, cx: &mut Context<Self>) -> (IconHandle, IconHandle) {
        let of = match drive.kind {
            // Asking for the icon of a share goes to its server, which may be off.
            DriveKind::Network => IconOf::NetworkDrive {
                connected: drive.connected,
            },
            _ => IconOf::Item(drive.root.clone()),
        };
        self.icon_pair(of, DRIVE_ICON, cx)
    }

    /// In the size of a list, and in the size of a tile on Home.
    fn icon_pair(
        &self,
        of: IconOf,
        large: f32,
        cx: &mut Context<Self>,
    ) -> (IconHandle, IconHandle) {
        let pixels = |size: f32| (size * self.scale).round() as u32;
        self.icons.update(cx, |icons, _| {
            (
                icons.get(of.clone(), pixels(16.)),
                icons.get(of, pixels(large)),
            )
        })
    }

    /// Asks every drive for its free space again: after an operation, when a window or Home comes to the front, and when
    /// a folder went away or came back with its drive. There is no timer for it.
    pub fn measure(&mut self) {
        for drive in &self.drives {
            let (answers, root) = (self.answers.clone(), drive.drive.root.clone());
            self.probe.ask(&drive.drive.root, move |info| {
                answers.unbounded_send(Answer::Volume(root, info)).ok();
            });
        }
    }

    /// The same, also for a server that has just not answered: it may be back.
    pub fn measure_again(&mut self) {
        self.probe.try_again();
        self.measure();
    }

    /// The icon of the Recycle Bin in the navigation pane.
    pub fn recycle_bin(&self) -> &IconHandle {
        &self.recycle_bin
    }

    /// The icons fit a screen with this scale from now on.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        if self.scale != scale {
            self.scale = scale;
            let drives = std::mem::take(&mut self.drives);
            self.drives = drives
                .into_iter()
                .map(|mut drive| {
                    (drive.icon, drive.icon_large) = self.drive_icons(&drive.drive, cx);
                    drive
                })
                .collect();
            self.pins_changed(cx);
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn drives(&self) -> &[DriveInfo] {
        &self.drives
    }

    /// The letters of the drives that are folders on other computers. `None` before Windows has said which drives there are.
    pub fn network_letters(&self) -> Option<Vec<char>> {
        let far = |d: &&DriveInfo| d.drive.kind == DriveKind::Network;
        let far = self.drives.iter().filter(far);
        (self.arrivals > 0).then(|| far.filter_map(|d| d.drive.root.drive_letter()).collect())
    }

    /// As before Windows has said anything.
    #[cfg(test)]
    pub fn forget_drives(&mut self) {
        self.drives.clear();
        self.arrivals = 0;
    }

    /// Goes up whenever Windows has said which drives there are.
    pub fn arrivals(&self) -> usize {
        self.arrivals
    }

    /// Whether a drive is a share with a letter.
    pub fn is_network(&self, root: &LocalPath) -> bool {
        let drive = self.drives.iter().find(|d| d.drive.root.is_same(root));
        drive.is_some_and(|drive| drive.drive.kind == DriveKind::Network)
    }

    /// Whether a drive is not there, as far as is known: before Windows has answered, no drive is missing.
    pub fn is_missing(&self, root: &LocalPath) -> bool {
        self.arrivals > 0 && !self.drives.iter().any(|d| d.drive.root.is_same(root))
    }

    /// What a drive was called that was here and is not any more: "USB (E:)".
    pub fn name_of_removed(&self, root: &LocalPath) -> Option<SharedString> {
        let gone = self.gone.iter().find(|(gone, _)| gone.is_same(root));
        gone.map(|(_, name)| name.clone())
    }

    pub fn pinned(&self) -> &[Pinned] {
        &self.pinned
    }

    pub fn known(&self, which: KnownFolder) -> Option<&LocalPath> {
        let known = self.known.iter().find(|(known, _)| *known == which);
        known.map(|(_, path)| path)
    }

    /// The person's word for a place: "Windows (C:)" for a drive, and otherwise its last part.
    pub fn title(&self, location: &Location) -> SharedString {
        if let Location::Local(path) = location
            && path.is_root()
            && let Some(drive) = self.drives.iter().find(|d| d.location.is_same(location))
        {
            return drive.name.clone();
        }
        location.title().into()
    }

    /// Whether the person's own order shows.
    pub fn is_rearranged(&self) -> bool {
        self.is_rearranged
    }

    pub fn is_pinned(&self, location: &Location) -> bool {
        self.pinned.iter().any(|pin| pin.location.is_same(location))
    }

    /// Whether this person has Clover.
    pub fn has_clover(&self) -> bool {
        let clover = self.outside.iter().find(|o| o.of == PinSource::Clover);
        clover.is_some_and(|clover| clover.is_there)
    }

    /// How many folders that somebody unpinned here are still kept by Explorer or Clover.
    pub fn hidden(&self) -> usize {
        let state = self.services.state.get();
        let hidden = state.hidden_pins.iter();
        hidden
            .filter(|place| kept_by(&place.0, &self.outside).is_some())
            .count()
    }

    /// For "Copy diagnostic info".
    pub fn diagnostics(&self) -> String {
        let own = self.pinned.iter().filter(|pin| pin.source.is_none());
        let (lines, mut left_out) = self.listed();
        let files = lines
            .iter()
            .filter(|line| self.wrong.get(&line.location.folder_key()) == Some(&Not::AFolder));
        left_out.extend(files.filter_map(|line| Some((line.source?, pins::Had::NoFolder))));
        pins::diagnostics(own.count(), &self.outside, &left_out, self.hidden())
    }

    /// A window shows its first frame. What Explorer and Clover have waits for it: asking loads parts of the shell, and
    /// the main thread has its own to load before.
    pub fn first_frame(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.is_drawn, true) {
            self.look_outside(cx);
        }
    }

    /// Asks File Explorer and Clover for their pins, if there is anything new, and whether the pinned folders are still
    /// there: when the first frame has been drawn and the drives are known, and whenever a window comes to the front. There
    /// is no timer for it.
    pub fn look_outside(&mut self, cx: &mut Context<Self>) {
        if self.arrivals == 0 || !self.is_drawn {
            return;
        }
        let explorer_pins = self.services.settings.get().explorer_pins;
        for outside in &mut self.outside {
            // Clover is looked for in any case: Settings has a switch for it only where it is found.
            if outside.asking || (outside.of == PinSource::Explorer && !explorer_pins) {
                continue;
            }
            outside.asking = true;
            let (answers, of) = (self.answers.clone(), outside.of);
            self.services.platform.places.outside_pins(
                of,
                outside.version,
                Box::new(move |pins| _ = answers.unbounded_send(Answer::Outside(of, pins))),
            );
        }
        self.look_at_pins(cx);
    }

    /// Returns whether anything is different now.
    fn outside_arrived(
        &mut self,
        of: PinSource,
        found: Result<Option<OutsidePins>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(outside) = self.outside.iter_mut().find(|outside| outside.of == of) else {
            return false;
        };
        outside.asking = false;
        let was_there = outside.is_there;
        let mut recents = std::mem::take(&mut outside.recents);
        let known = recents.clone();
        let (is_there, pins, version, trouble, note) = match found {
            Ok(None) => {
                outside.recents = recents;
                return false;
            }
            Ok(Some(found)) => {
                let before = std::mem::replace(&mut recents, found.recents).folders;
                // The order in the navigation pane stays as long as Bex runs.
                recents.folders.sort_by_key(|folder| {
                    let place = before.iter().position(|old| old.is_same(folder));
                    place.unwrap_or(usize::MAX)
                });
                (true, found.pins, found.version, None, found.note)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let note = error.text().unwrap_or("not found").to_owned();
                recents = OutsideRecents::default();
                (false, Vec::new(), None, None, note)
            }
            // It may be in use, or be written at the moment. What was known before stays until it can be read.
            Err(error) => {
                let trouble = Some(error.to_string());
                if trouble != outside.trouble {
                    log::warn!("the pins of {of:?} can't be read: {error}");
                }
                let note = std::mem::take(&mut outside.note);
                (true, std::mem::take(&mut outside.pins), None, trouble, note)
            }
        };
        let changed = was_there != is_there || outside.pins != pins || trouble.is_some();
        // Also that Clover isn't there: "my bookmarks are missing" can only be explained by where they were looked for.
        if trouble.is_none() && (changed || note != outside.note) {
            log::info!("{} pins of {of:?}: {note}", pins.len());
        }
        if changed && trouble.is_none() {
            perf::mark(match of {
                PinSource::Explorer => "pins of Explorer known",
                PinSource::Clover => "pins of Clover known",
            });
        }
        (outside.is_there, outside.pins) = (is_there, pins);
        (outside.version, outside.trouble, outside.note) = (version, trouble, note);
        if of == PinSource::Explorer && outside.trouble.is_none() {
            let folders = outside.pins.iter().map(|pin| pin.folder.clone());
            let now: Vec<Place> = folders.map(|at| Location::Local(at).into()).collect();
            if self.services.state.get().explorer_pins != now {
                self.services
                    .state
                    .update(|state| state.explorer_pins = now);
            }
        }
        let used = recents != known;
        outside.recents = recents;
        if changed {
            cx.defer(settings_rows_changed); // the switch for Clover, and how many are hidden
        }
        changed || used
    }

    /// Whether a place is on a disk in this PC, so that looking at it asks nobody else.
    fn is_here(&self, location: &Location) -> bool {
        let Location::Local(path) = location else {
            return false;
        };
        let root = path.root();
        !path.is_unc()
            && self.drives.iter().any(|drive| {
                drive.drive.root == root
                    && matches!(drive.drive.kind, DriveKind::Fixed | DriveKind::Removable)
            })
    }

    /// Looks whether the pinned folders on the disks of this PC are there. Those on other computers are never looked at:
    /// a server that is off would hold it up for a minute. Whether they answer shows when somebody opens them.
    fn look_at_pins(&mut self, cx: &mut Context<Self>) {
        let pins = self.pinned.iter().map(|pin| &pin.location);
        // Also what is left out now because it is a file.
        let kept = self.outside.iter().flat_map(|outside| &outside.pins);
        let kept: Vec<Location> = kept
            .map(|pin| Location::Local(pin.folder.clone()))
            .collect();
        let here: HashMap<String, Location> = pins
            .chain(&kept)
            .filter(|at| self.is_here(at) && at.local().is_some_and(|path| !path.is_root()))
            .map(|at| (at.folder_key(), at.clone()))
            .collect();
        if here.is_empty() {
            return;
        }
        let (backends, answers) = (self.services.backends.clone(), self.answers.clone());
        self.looking = Some(cx.background_spawn(async move {
            let look = |(key, at)| (key, look_at(&at, &backends));
            let looked = here.into_iter().map(look).collect();
            answers.unbounded_send(Answer::Looked(looked)).ok();
        }));
    }

    /// Somebody opened a folder. That tells whether it is there, also for one on another computer.
    pub fn was_opened(&mut self, location: &Location, is_there: bool, cx: &mut Context<Self>) {
        let key = location.folder_key();
        if self.is_pinned(location) && self.wrong.contains_key(&key) == is_there {
            if is_there {
                self.wrong.remove(&key);
            } else {
                let not = match self.is_here(location) {
                    true => Not::There,
                    false => Not::Answering,
                };
                self.wrong.insert(key, not);
            }
            self.pins_changed(cx);
            cx.notify();
        }
    }

    /// Somebody opened a folder, and its server answered that it can't be listed. A bookmark can lead to a file there, which
    /// is left out from then on as files on this PC are. The server is only asked now because it has just answered.
    pub fn was_refused(&mut self, location: &Location, cx: &mut Context<Self>) {
        let from_outside = |pin: &Pinned| pin.source.is_some() && pin.location.is_same(location);
        if !self.pinned.iter().any(from_outside) {
            return;
        }
        let (backends, answers) = (self.services.backends.clone(), self.answers.clone());
        let at = location.clone();
        cx.background_spawn(async move {
            let looked = vec![(at.folder_key(), look_at(&at, &backends))];
            answers.unbounded_send(Answer::Looked(looked)).ok();
        })
        .detach();
    }

    /// Settings were changed.
    pub fn settings_changed(&mut self, cx: &mut Context<Self>) {
        self.pins_changed(cx);
        self.look_outside(cx);
        cx.notify();
    }

    /// Adds a folder to Bex's own pins, or takes it away. One that another program keeps too is hidden then, and the
    /// answer says who that is.
    pub fn set_pinned(
        &mut self,
        location: &Location,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Option<PinSource> {
        let before = self.own_pins();
        let mut own = before.clone();
        own.retain(|place| !place.is_same(location));
        if pinned {
            own.push(location.clone());
        }
        let keeper = kept_by(location, &self.outside).filter(|_| !pinned);
        self.services.state.update(|state| {
            if own != before {
                state.pinned = Some(own.into_iter().map(Into::into).collect());
            }
            state.hidden_pins.retain(|place| !place.0.is_same(location));
            if keeper.is_some() {
                state.hidden_pins.push(location.clone().into());
            }
        });
        self.pins_changed(cx);
        self.look_at_pins(cx);
        cx.notify();
        keeper
    }

    /// Puts folders before one of the rows of the section, or behind the last one. Those without a row there become Bex's
    /// own pins.
    pub fn place_pins(
        &mut self,
        folders: &[Location],
        before: Option<&Location>,
        cx: &mut Context<Self>,
    ) {
        let rows = self.pinned.iter().filter(|pin| pin.movable);
        let shown: Vec<Location> = rows.map(|pin| pin.location.clone()).collect();
        let has = |list: &[Location], at: &Location| list.iter().any(|known| known.is_same(at));
        let state = self.services.state.get();
        let known: Vec<Location> = state.pin_order.iter().map(|at| at.0.clone()).collect();
        let known = if known.is_empty() { &shown } else { &known };
        let order = pins::with_moved(known, &shown, folders, before);
        let new: Vec<&Location> = folders.iter().filter(|at| !has(&shown, at)).collect();
        let on_screen = order.iter().filter(|at| has(&shown, at));
        if new.is_empty() && on_screen.zip(&shown).all(|(now, then)| now.is_same(then)) {
            return;
        }
        let mut own = self.own_pins();
        for at in &new {
            if !has(&own, at) {
                own.push((*at).clone());
            }
        }
        self.services.state.update(|state| {
            state.pin_order = order.into_iter().map(Into::into).collect();
            if !new.is_empty() {
                state.pinned = Some(own.into_iter().map(Into::into).collect());
                let is_new = |place: &Place| new.iter().any(|at| at.is_same(&place.0));
                state.hidden_pins.retain(|place| !is_new(place));
            }
        });
        self.pins_changed(cx);
        self.look_at_pins(cx);
        cx.notify();
    }

    /// The pinned folders stand as without the person's own order again.
    pub fn forget_order(&mut self, cx: &mut Context<Self>) {
        self.services.state.update(|state| state.pin_order.clear());
        self.pins_changed(cx);
        cx.notify();
    }

    /// Puts the rows into the person's order, if there is one. Those inside the rows of Clover come after them.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        pins::find_movable(&mut self.pinned);
        let was_rearranged = std::mem::take(&mut self.is_rearranged);
        let state = self.services.state.get();
        if !state.pin_order.is_empty() {
            let known: Vec<Location> = state.pin_order.iter().map(|at| at.0.clone()).collect();
            let rows = self.pinned.iter().filter(|pin| pin.movable);
            let rows: Vec<_> = rows.map(|pin| (pin.location.clone(), pin.part)).collect();
            let order = pins::with_new(&known, &rows);
            // Kept at once: where a new one stands must not change with what is before it in its own list later.
            if order.len() > known.len() {
                self.services.state.update(|state| {
                    state.pin_order = order.iter().cloned().map(Into::into).collect();
                });
            }
            let order = order.iter().enumerate();
            let order: HashMap<_, _> = order
                .map(|(at, folder)| (folder.folder_key(), at))
                .collect();
            let before: Vec<SharedString> = self.pinned.iter().map(|pin| pin.id.clone()).collect();
            self.pinned.sort_by_cached_key(|pin| {
                match pin.movable {
                    true => order.get(&pin.location.folder_key()).copied(),
                    false => None,
                }
                .unwrap_or(usize::MAX)
            });
            self.is_rearranged = self.pinned.iter().map(|pin| &pin.id).ne(&before);
        }
        if was_rearranged != self.is_rearranged {
            cx.defer(settings_rows_changed);
        }
    }

    /// What the section "Recent" shows, from the top down.
    pub fn recent(&self) -> &[Recent] {
        &self.recent
    }

    /// What File Explorer lists of files and folders. Nothing where Settings say that Bex doesn't show it.
    pub fn explorer_recents(&self) -> Option<&OutsideRecents> {
        let explorer = self.outside.iter().find(|o| o.of == PinSource::Explorer);
        let shows = self.services.settings.get().explorer_pins;
        explorer.filter(|_| shows).map(|explorer| &explorer.recents)
    }

    /// Somebody did something in a folder, or clicked it in the section "Recent".
    pub fn worked_in(&mut self, folder: &Location, cx: &mut Context<Self>) {
        if !self.is_pinned(folder) {
            let shown: Vec<Location> = self.recent.iter().map(|r| r.location.clone()).collect();
            let state = &self.services.state;
            state.update(|state| state.worked_in(folder, Time::now(), &shown));
            if !shown.iter().any(|at| at.is_same(folder)) {
                self.recent_changed(cx);
                cx.notify();
            }
        }
    }

    /// Takes a folder out of the section "Recent".
    pub fn remove_recent(&mut self, folder: &Location, cx: &mut Context<Self>) {
        self.services
            .state
            .update(|state| state.recent_removed(folder));
        self.recent_changed(cx);
        cx.notify();
    }

    fn recent_changed(&mut self, cx: &mut Context<Self>) {
        let state = self.services.state.get();
        let explorer = self.explorer_recents();
        let explorer = explorer.map_or(&[][..], |recents| &recents.folders);
        let is_pinned = |at: &Location| self.is_pinned(at);
        let (own, hidden) = (&state.recent_folders, &state.hidden_recents);
        let mut names = HashSet::new();
        self.recent = recents::section(own, explorer, hidden, is_pinned)
            .into_iter()
            .map(|location| {
                let name = self.title(&location);
                let id = match names.insert(name.clone()) {
                    true => name.clone(),
                    false => location.to_string().into(),
                };
                // The usual icon: the folder is not looked at, wherever it is.
                let (icon, _) = self.pin_icons(&location, true, cx);
                Recent {
                    id,
                    location,
                    name,
                    icon,
                }
            })
            .collect();
    }

    /// Brings back every pin of another program that was unpinned here.
    pub fn show_hidden(&mut self, cx: &mut Context<Self>) {
        self.services
            .state
            .update(|state| state.hidden_pins.clear());
        self.pins_changed(cx);
        self.look_at_pins(cx);
        cx.notify();
    }

    /// The folders that were pinned in Bex.
    fn own_pins(&self) -> Vec<Location> {
        match &self.services.state.get().pinned {
            Some(pinned) => pinned.iter().map(|place| place.0.clone()).collect(),
            None => [
                KnownFolder::Desktop,
                KnownFolder::Downloads,
                KnownFolder::Documents,
                KnownFolder::Pictures,
            ]
            .into_iter()
            .filter_map(|which| self.known(which).cloned().map(Location::Local))
            .collect(),
        }
    }

    /// All pins that are to be shown, and what of the other programs' isn't.
    fn listed(&self) -> (Vec<pins::Line>, Vec<(PinSource, pins::Had)>) {
        let settings = self.services.settings.get();
        let shown = self.outside.iter().filter(|outside| match outside.of {
            PinSource::Explorer => settings.explorer_pins,
            PinSource::Clover => settings.clover_bookmarks,
        });
        one_list(
            self.own_pins(),
            shown,
            &self.services.state.get().hidden_pins,
        )
    }

    fn pins_changed(&mut self, cx: &mut Context<Self>) {
        // Also after a change of the scale, or when all icons were forgotten.
        let size = (16. * self.scale).round() as u32;
        let icon = |icons: &mut Icons, _: &mut Context<Icons>| icons.get(IconOf::RecycleBin, size);
        self.recycle_bin = self.icons.update(cx, icon);
        let mut names = HashSet::new();
        self.pinned = (self.listed().0)
            .into_iter()
            .filter_map(|line| {
                let wrong = self.wrong.get(&line.location.folder_key());
                if line.source.is_some() && wrong == Some(&Not::AFolder) {
                    return None; // a bookmark can be of a file
                }
                let location = line.location;
                let name = match line.name {
                    Some(name) => name.into(),
                    None => self.title(&location),
                };
                let id = match names.insert(name.clone()) {
                    true => name.clone(),
                    false => location.to_string().into(),
                };
                let is_missing = |path: &LocalPath| !path.is_unc() && self.is_missing(&path.root());
                let unavailable = wrong.is_some() || location.local().is_some_and(is_missing);
                // Before Explorer has answered, only the order is of use: the icons of the first folder come first.
                let is_early = line.source == Some(PinSource::Explorer)
                    && self
                        .outside
                        .iter()
                        .any(|o| line.source == Some(o.of) && !o.is_there);
                let (icon, icon_large) = self.pin_icons(&location, unavailable || is_early, cx);
                Some(Pinned {
                    id,
                    name,
                    inside: location
                        .parent()
                        .map(|parent| parent.to_string())
                        .unwrap_or_default()
                        .into(),
                    location,
                    icon,
                    icon_large,
                    source: line.source,
                    group: line.group,
                    unavailable,
                    part: line.part,
                    movable: false,
                })
            })
            .collect();
        self.arrange(cx);
        self.recent_changed(cx);
    }

    /// The icon that a folder has of its own is only asked for on the disks of this PC. Everywhere else it is the usual
    /// one: a server that is off must not be asked for a picture.
    fn pin_icons(
        &self,
        location: &Location,
        unavailable: bool,
        cx: &mut Context<Self>,
    ) -> (IconHandle, IconHandle) {
        if let Location::S3 { .. } = location {
            let glyph = IconHandle::new(IconName::Cloud);
            return (glyph.clone(), glyph);
        }
        if let Some(drive) = self.drives.iter().find(|d| d.location.is_same(location)) {
            return (drive.icon.clone(), drive.icon_large.clone());
        }
        let of = match location.local() {
            Some(path) if !unavailable && self.is_here(location) => IconOf::Item(path.clone()),
            _ => IconOf::Folder,
        };
        self.icon_pair(of, PINNED_ICON, cx)
    }
}

/// Says what is wrong with a pin. Blocks as long as the disk does.
fn look_at(at: &Location, backends: &Backends) -> Option<Not> {
    match backends.for_location(at).and_then(|disk| disk.stat(at)) {
        Ok(entry) if entry.kind.is_container() => None,
        Ok(_) => Some(Not::AFolder),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Offline) => {
            Some(Not::There)
        }
        Err(_) => None, // it is there, whatever else is wrong with it
    }
}
