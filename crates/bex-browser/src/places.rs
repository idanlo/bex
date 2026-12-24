//! Drives, known folders and pins: what Home, This PC and the navigation pane show.

use bex_core::{Location, error::Result, path::LocalPath};
use bex_platform::{Drive, DriveKind, IconOf, KnownFolder, Registration, VolumeInfo, VolumeProbe};
use bex_ui::{IconName, IconSource};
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

/// A folder that is pinned.
#[derive(Clone)]
pub(crate) struct Pinned {
    pub location: Location,
    pub name: SharedString,
    /// The folder it is in, for Home.
    pub inside: SharedString,
    pub icon: IconHandle,
    pub icon_large: IconHandle,
}

enum Answer {
    Loaded(Found),
    Volume(LocalPath, Result<VolumeInfo>),
    DrivesChanged,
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
            let shown: Vec<IconSource> = drives.chain(pins).map(IconHandle::source).collect();
            if shown != places.shown {
                places.shown = shown;
                cx.notify();
            }
        })
        .detach();
        let mut places = Self {
            services: services.clone(),
            probe: VolumeProbe::new(services.platform.places.clone()),
            icons,
            known: Vec::new(),
            drives: Vec::new(),
            arrivals: 0,
            gone: Vec::new(),
            pinned: Vec::new(),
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
                self.pins_changed(cx);
                self.measure();
            }
            Answer::Volume(root, info) => {
                let Some(index) = self.drives.iter().position(|d| d.drive.root == root) else {
                    return;
                };
                match info {
                    Ok(info) => {
                        let drive = self.drives[index].drive.clone();
                        self.drives[index] = self.describe(drive, Some(&info), cx);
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
        let (icon, icon_large) = match drive.kind {
            // Asking for the icon of a share goes to its server, which may be off.
            DriveKind::Network => {
                let glyph = IconHandle::new(match drive.connected {
                    true => IconName::MapDrive,
                    false => IconName::Disconnect,
                });
                (glyph.clone(), glyph)
            }
            _ => self.icon_pair(&drive.root, DRIVE_ICON, cx),
        };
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

    /// In the size of a list, and in the size of a tile on Home.
    fn icon_pair(
        &self,
        path: &LocalPath,
        large: f32,
        cx: &mut Context<Self>,
    ) -> (IconHandle, IconHandle) {
        let pixels = |size: f32| (size * self.scale).round() as u32;
        self.icons.update(cx, |icons, _| {
            (
                icons.get(IconOf::Item(path.clone()), pixels(16.)),
                icons.get(IconOf::Item(path.clone()), pixels(large)),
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

    /// The icons fit a screen with this scale from now on.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        if self.scale != scale {
            self.scale = scale;
            let drives = std::mem::take(&mut self.drives);
            self.drives = drives
                .into_iter()
                .map(|mut drive| {
                    if drive.drive.kind != DriveKind::Network {
                        (drive.icon, drive.icon_large) =
                            self.icon_pair(&drive.drive.root, DRIVE_ICON, cx);
                    }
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

    pub fn is_pinned(&self, location: &Location) -> bool {
        self.pinned.iter().any(|pin| pin.location.is_same(location))
    }

    /// Adds a folder to the pins, or takes it away.
    pub fn set_pinned(&mut self, location: &Location, pinned: bool, cx: &mut Context<Self>) {
        let mut places: Vec<Location> =
            self.pinned.iter().map(|pin| pin.location.clone()).collect();
        places.retain(|place| !place.is_same(location));
        if pinned {
            places.push(location.clone());
        }
        let places = places.into_iter().map(Into::into).collect();
        self.services
            .state
            .update(|state| state.pinned = Some(places));
        self.pins_changed(cx);
        cx.notify();
    }

    fn pins_changed(&mut self, cx: &mut Context<Self>) {
        let places: Vec<Location> = match &self.services.state.get().pinned {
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
        };
        self.pinned = places
            .into_iter()
            .map(|location| {
                let (icon, icon_large) = match &location {
                    Location::Local(path) if !path.is_unc() => {
                        self.icon_pair(path, PINNED_ICON, cx)
                    }
                    _ => {
                        let glyph = IconHandle::new(match location {
                            Location::S3 { .. } => IconName::Cloud,
                            _ => IconName::Folder,
                        });
                        (glyph.clone(), glyph)
                    }
                };
                Pinned {
                    name: location.title().into(),
                    inside: location
                        .parent()
                        .map(|parent| parent.to_string())
                        .unwrap_or_default()
                        .into(),
                    location,
                    icon,
                    icon_large,
                }
            })
            .collect();
    }
}
