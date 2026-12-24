//! Home, Pinned and This PC in the navigation pane, with the folders and drives of this computer.
//!
//! The Files tab brings sections that open like a tree and can be changed. These go away then.

use std::sync::Arc;

use bex_core::{Location, path::LocalPath, worker::Worker};
use bex_platform::{Drive, Format, KnownFolder, VolumeInfo, VolumeProbe};
use bex_settings::perf;
use bex_ui::IconName;
use bex_workbench::{
    AppState, MenuEntry, MenuItem, NavNode, NavSection, OpenIn, Workbench, register_nav_section,
};
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use gpui::{App, AppContext as _, Context, Entity, SharedString, Window};

use crate::tabs;

/// What is pinned until the person pins something.
const PINNED: [KnownFolder; 4] = [
    KnownFolder::Desktop,
    KnownFolder::Downloads,
    KnownFolder::Documents,
    KnownFolder::Pictures,
];

/// What the threads find out.
enum Found {
    Places {
        known: Vec<(KnownFolder, LocalPath)>,
        drives: Vec<Drive>,
    },
    Volume(LocalPath, VolumeInfo),
}

/// Where things are on this computer. One for the process: observe it to follow.
pub struct Places {
    format: Arc<dyn Format>,
    /// Drives answer when they like. One that hangs holds up nobody else.
    volumes: VolumeProbe,
    found: UnboundedSender<Found>,
    known: Vec<(KnownFolder, LocalPath)>,
    drives: Vec<(Drive, Option<VolumeInfo>)>,
}

impl Places {
    fn new(platform: &bex_platform::Services, cx: &mut Context<Self>) -> Self {
        let (found, mut arriving) = mpsc::unbounded();
        cx.spawn(async move |this, cx| {
            while let Some(found) = arriving.next().await {
                if this.update(cx, |this, cx| this.arrived(found, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // The first question loads parts of the shell, so a thread asks.
        let worker = Worker::new("bex-places");
        let load = {
            let (places, found) = (platform.places.clone(), found.clone());
            move || {
                let known = KnownFolder::ALL
                    .into_iter()
                    .filter_map(|which| Some((which, places.known_folder(which)?)))
                    .collect();
                let drives = places.drives();
                // The receiver is gone only when Bex is closing.
                _ = found.unbounded_send(Found::Places { known, drives });
            }
        };
        let changed = {
            let (worker, load) = (worker.clone(), load.clone());
            move || _ = worker.post(load.clone())
        };
        let places = platform.places.clone();
        // Registered before the first look, so that no drive arrives in between.
        worker.post(move || {
            match places.on_drives_changed(Arc::new(changed)) {
                // It is wanted for as long as Bex runs.
                Ok(registration) => std::mem::forget(registration),
                Err(error) => log::debug!("new drives are not noticed: {error}"),
            }
            load();
        });
        Self {
            volumes: VolumeProbe::new(platform.places.clone()),
            format: platform.format.clone(),
            found,
            known: Vec::new(),
            drives: Vec::new(),
        }
    }

    fn arrived(&mut self, found: Found, cx: &mut Context<Self>) {
        match found {
            Found::Places { known, drives } => {
                self.known = known;
                let before = std::mem::take(&mut self.drives);
                self.drives = drives
                    .into_iter()
                    .map(|drive| {
                        let same = before.iter().find(|(earlier, _)| *earlier == drive);
                        let info = same.and_then(|(_, info)| info.clone());
                        (drive, info)
                    })
                    .collect();
                self.measure();
                perf::mark("folders and drives known");
            }
            Found::Volume(root, info) => {
                let of = self.drives.iter_mut().find(|(drive, _)| drive.root == root);
                if let Some((_, known)) = of {
                    *known = Some(info);
                }
                perf::mark("drive answered");
            }
        }
        cx.notify();
    }

    /// Asks every drive for its name and free space.
    fn measure(&self) {
        for (drive, _) in &self.drives {
            let (found, root) = (self.found.clone(), drive.root.clone());
            self.volumes.ask(&drive.root, move |info| match info {
                Ok(info) => _ = found.unbounded_send(Found::Volume(root, info)),
                // The drive stays in the list with the name it has without an answer.
                Err(error) => log::debug!("{}: {error}", root.display()),
            });
        }
    }

    /// What to call a place: "Local Disk (C:)" for a drive, and otherwise the last part of the path.
    pub fn title(&self, location: &Location) -> SharedString {
        let drive = self
            .drives
            .iter()
            .filter(|_| location.local().is_some_and(LocalPath::is_root))
            .find(|(drive, _)| Location::Local(drive.root.clone()).is_same(location));
        match drive {
            Some((drive, info)) => drive.display_name(info.as_ref()).into(),
            None => location.title().into(),
        }
    }

    fn pinned(&self, cx: &App) -> Vec<Location> {
        match &AppState::get(cx).pinned {
            Some(places) => places.iter().map(|place| place.0.clone()).collect(),
            None => PINNED
                .into_iter()
                .filter_map(|which| {
                    let (_, path) = self.known.iter().find(|(known, _)| *known == which)?;
                    Some(Location::Local(path.clone()))
                })
                .collect(),
        }
    }
}

/// How full a drive is, for its row: from 0 to 1, "71.4 GB free", and "71.4 GB free of 476 GB, 85% used".
fn space(info: &VolumeInfo, format: &dyn Format) -> Option<(f32, String, String)> {
    if info.total == 0 {
        return None;
    }
    let used = 1. - (info.free as f64 / info.total as f64).clamp(0., 1.) as f32;
    let free = format!("{} free", format.size(info.free));
    let all = format.size(info.total);
    let description = format!("{free} of {all}, {:.0}% used", used * 100.);
    Some((used, free, description))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Home,
    Pinned,
    ThisPc,
}

struct Section {
    part: Part,
    places: Entity<Places>,
}

impl Section {
    /// The automation id of the header, and how the state calls the section.
    fn id(&self) -> &'static str {
        match self.part {
            Part::Home => "nav.home",
            Part::Pinned => "nav.pinned",
            Part::ThisPc => "nav.thispc",
        }
    }

    fn rows(&self, cx: &App) -> Vec<NavNode> {
        let places = self.places.read(cx);
        match self.part {
            Part::Home => {
                vec![NavNode::new(self.id(), "Home", IconName::Home).location(Location::Home)]
            }
            Part::Pinned => places
                .pinned(cx)
                .into_iter()
                .map(|location| {
                    let name = places.title(&location);
                    NavNode::new(format!("nav.pinned:{name}"), name, IconName::Folder)
                        .location(location)
                })
                .collect(),
            Part::ThisPc => places
                .drives
                .iter()
                .map(|(drive, info)| {
                    let letter = drive.root.drive_letter().map(String::from);
                    let id = format!("nav.drive:{}", letter.unwrap_or_default());
                    let name = drive.display_name(info.as_ref());
                    let mut node = NavNode::new(id, name, IconName::Storage)
                        .location(Location::Local(drive.root.clone()));
                    let space = info.as_ref().and_then(|info| space(info, &*places.format));
                    if let Some((used, free, all)) = space {
                        node.meter = Some(used);
                        node.detail = Some(free.into());
                        node.description = Some(all.into());
                    }
                    node
                })
                .collect(),
        }
    }
}

impl NavSection for Section {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        let rows = self.rows(cx);
        let name = match self.part {
            Part::Home => return rows,
            Part::Pinned => "Pinned",
            Part::ThisPc => "This PC",
        };
        let closed = AppState::get(cx)
            .closed_sections
            .iter()
            .any(|id| id == self.id());
        vec![NavNode::header(self.id(), name, !closed, rows)]
    }

    fn set_expanded(
        &mut self,
        _: &SharedString,
        expanded: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.id();
        AppState::update(cx, |state| {
            state.closed_sections.retain(|closed| closed != id);
            if !expanded {
                state.closed_sections.push(id.into());
            }
        });
        cx.notify();
    }

    fn activate(
        &mut self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = self.rows(cx).into_iter().find(|row| row.id == *id);
        if let Some(location) = row.and_then(|row| row.location) {
            workbench.update(cx, |workbench, cx| {
                workbench.open_location(location, None, open_in, window, cx);
            });
        }
    }

    fn menu(
        &mut self,
        id: &SharedString,
        workbench: &Entity<Workbench>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        let row = self.rows(cx).into_iter().find(|row| row.id == *id);
        let Some(location) = row.and_then(|row| row.location) else {
            return Vec::new();
        };
        let open = |id: &'static str, name: &'static str, open_in: OpenIn| {
            let (workbench, location) = (workbench.downgrade(), location.clone());
            MenuItem::new(id, name)
                .on_choose(move |window, cx| {
                    let location = location.clone();
                    workbench
                        .update(cx, |workbench, cx| {
                            workbench.open_location(location, None, open_in, window, cx);
                        })
                        .ok();
                })
                .into()
        };
        let mut entries = vec![
            open("openinnewtab", "Open in new tab", OpenIn::NewTab),
            open("openinnewwindow", "Open in new window", OpenIn::NewWindow),
        ];
        let more = tabs::menu_entries(&location);
        if !more.is_empty() {
            entries.push(MenuEntry::Separator);
            entries.extend(more);
        }
        entries
    }

    fn reveal(&mut self, keys: &[SharedString], window: &mut Window, cx: &mut Context<Self>) {
        let leads_there = |row: &NavNode| row.key.as_ref().is_some_and(|key| keys.contains(key));
        if self.part != Part::Home && self.rows(cx).iter().any(leads_there) {
            self.set_expanded(&self.id().into(), true, window, cx);
        }
    }
}

/// Starts to look for folders and drives, and registers the sections that show them.
pub fn init(platform: &bex_platform::Services, cx: &mut App) -> Entity<Places> {
    let places = cx.new(|cx| Places::new(platform, cx));
    for (order, part) in [(0, Part::Home), (100, Part::Pinned), (200, Part::ThisPc)] {
        let section = cx.new(|cx| {
            cx.observe(&places, |_, _, cx| cx.notify()).detach();
            Section {
                part,
                places: places.clone(),
            }
        });
        register_nav_section(order, section, cx);
    }
    places
}
