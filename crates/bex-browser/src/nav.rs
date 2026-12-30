//! Home, Pinned, Recent and This PC in the navigation pane.

use std::collections::{HashMap, HashSet};

use bex_core::Location;
use bex_platform::{IconOf, PinGroup};
use bex_ui::IconName;
use bex_workbench::{
    AppState, MenuEntry, MenuItem, NavNode, NavSection, OpenIn, Workbench, keymap, nav_key,
    register_nav_section,
};
use gpui::{App, AppContext as _, Context, Entity, SharedString, Task, Window};

use crate::{
    clipboard::copy_as_path,
    commands::{Subfolder, subfolders},
    context_menu::show_properties,
    icons::IconHandle,
    network,
    pins::{self, Pinned},
    places::Places,
    shared::{Shared, measure_drives},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Home,
    Pinned,
    Recent,
    ThisPc,
}

/// The folders inside a row that is open.
#[derive(Default)]
struct Branch {
    folders: Vec<Subfolder>,
    _reading: Option<Task<()>>,
}

struct Section {
    kind: Kind,
    places: Entity<Places>,
    expanded: bool,
    /// By [`nav_key`]: the same for every row that shows a folder.
    open: HashMap<SharedString, Branch>,
    /// The bookmark folders of Clover that are open, by the end of their automation id.
    groups: HashSet<SharedString>,
    folder_icon: IconHandle,
}

pub(crate) fn register(cx: &mut App) {
    let closed = Shared::of(cx).services.state.get().closed_sections.clone();
    let kinds = [
        (0, Kind::Home),
        (100, Kind::Pinned),
        (150, Kind::Recent),
        (200, Kind::ThisPc),
    ];
    for (order, kind) in kinds {
        let shared = Shared::of(cx);
        let (places, icons) = (shared.places.clone(), shared.icons.clone());
        let expanded = !closed.iter().any(|id| id == kind.id());
        let section = cx.new(|cx| {
            cx.observe(&places, |_, _, cx| cx.notify()).detach();
            Section {
                kind,
                places,
                expanded,
                open: HashMap::new(),
                groups: HashSet::new(),
                folder_icon: icons.update(cx, |icons, _| icons.get(IconOf::Folder, 16)),
            }
        });
        register_nav_section(order, section, cx);
    }
    // Other programs fill disks too. Looking at the window is when it matters, so there is no timer for it.
    cx.observe_new::<Workbench>(|_, window, cx| {
        if let Some(window) = window {
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    measure_drives(cx);
                }
            })
            .detach();
        }
    })
    .detach();
}

/// How the automation id of a bookmark folder starts.
const GROUP: &str = "nav.pinned.group:";

/// How the automation id of a recent folder starts.
const RECENT: &str = "nav.recent:";

/// The name of the row for many bookmarks that are in no bookmark folder.
const LOOSE: SharedString = SharedString::new_static("Clover bookmarks");

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Self::Home => "nav.home",
            Self::Pinned => "nav.pinned",
            Self::Recent => "nav.recent",
            Self::ThisPc => "nav.thispc",
        }
    }
}

impl Section {
    /// Adds the rows inside a folder, as deep as they are open.
    fn with_children(&self, mut node: NavNode, location: &Location) -> NavNode {
        let branch = self.open.get(&nav_key(location));
        node.expanded = Some(branch.is_some());
        if let Some(branch) = branch {
            node.children = branch
                .folders
                .iter()
                .map(|folder| {
                    let id = format!("nav.folder:{}", folder.location);
                    let node = NavNode::new(id, folder.name.clone(), self.folder_icon.source())
                        .location(folder.location.clone());
                    self.with_children(node, &folder.location)
                })
                .collect();
        }
        node
    }

    /// The pinned folders. Those in a bookmark folder are inside a row of its name, which is closed at first. The rows follow
    /// one another as the bookmark folders do in Clover.
    fn pinned_rows(&self, places: &Places) -> Vec<NavNode> {
        let mut rows: Vec<(Option<&PinGroup>, NavNode)> = Vec::new();
        let mut names: HashSet<SharedString> = HashSet::new();
        let mut loose_at = None;
        let is_loose = |pin: &Pinned| pin.group.is_none() && !pin.movable;
        if places.pinned().iter().any(is_loose) {
            names.insert(LOOSE); // a bookmark folder can have that name too
        }
        for pinned in places.pinned() {
            let row = || {
                let id = format!("nav.pinned:{}", pinned.id);
                let mut node = NavNode::new(id, pinned.name.clone(), pinned.icon.source())
                    .location(pinned.location.clone());
                node.unavailable = pinned.unavailable;
                node.movable = pinned.movable;
                if let Some(source) = pinned.source {
                    node.source = Some(pins::source_text(source).into());
                    node.description = Some(pinned.location.to_string().into());
                }
                self.with_children(node, &pinned.location)
            };
            let closed_row = |key: &SharedString, name: SharedString| {
                let id = format!("{GROUP}{key}");
                let mut node = NavNode::new(id, name, self.folder_icon.source());
                node.expanded = Some(self.groups.contains(key));
                node
            };
            let at = if let Some(group) = &pinned.group {
                let known = rows.iter().rposition(|(of, _)| *of == Some(group));
                known.unwrap_or_else(|| {
                    let name = SharedString::from(&group.name);
                    let key = match names.insert(name.clone()) {
                        true => name.clone(),
                        false => format!("{name}#{}", group.place).into(),
                    };
                    let mut node = closed_row(&key, name);
                    node.source = Some("Bookmark folder in Clover".into());
                    // Those inside it can have been first, and it still comes before them.
                    let is_after =
                        |of: &Option<&PinGroup>| of.is_some_and(|of| of.place > group.place);
                    let before = rows.iter().rposition(|(of, _)| !is_after(of));
                    let at = before.map_or(0, |before| before + 1);
                    rows.insert(at, (Some(group), node));
                    at
                })
            } else if is_loose(pinned) {
                *loose_at.get_or_insert_with(|| {
                    rows.push((None, closed_row(&LOOSE, LOOSE)));
                    rows.len() - 1
                })
            } else {
                rows.push((None, row()));
                continue;
            };
            if rows[at].1.expanded == Some(true) {
                let row = row();
                rows[at].1.children.push(row);
            }
        }
        rows.into_iter().map(|(_, node)| node).collect()
    }

    /// The place a row stands for.
    fn find(&self, id: &SharedString, cx: &App) -> Option<Location> {
        fn within(nodes: Vec<NavNode>, id: &SharedString) -> Option<Location> {
            nodes.into_iter().find_map(|node| {
                if node.id == *id {
                    return node.location;
                }
                within(node.children, id)
            })
        }
        within(self.nodes(cx), id)
    }

    /// "Move up" and "Move down" for a pinned folder that has a row of its own.
    fn moves(&self, id: &SharedString, cx: &App) -> Vec<MenuEntry> {
        let rows = self.places.read(cx).pinned().iter();
        let rows: Vec<&Pinned> = rows.filter(|pin| pin.movable).collect();
        let is_it = |pin: &&Pinned| id.strip_prefix("nav.pinned:") == Some(&*pin.id);
        let Some(at) = rows.iter().position(is_it) else {
            return Vec::new();
        };
        let entry = |id: &'static str, name: &'static str, key, before: usize, possible: bool| {
            let moved = rows[at].location.clone();
            let before = rows.get(before).map(|pin| pin.location.clone());
            MenuItem::new(id, name)
                .shortcut(keymap::shortcut(key, cx))
                .disabled(!possible)
                .on_choose(move |_, cx| {
                    pins::place(std::slice::from_ref(&moved), before.as_ref(), cx);
                })
                .into()
        };
        let (up, down) = (at.saturating_sub(1), at + 2);
        vec![
            entry("moveup", "Move up", "nav.move_up", up, at > 0),
            entry(
                "movedown",
                "Move down",
                "nav.move_down",
                down,
                at + 1 < rows.len(),
            ),
        ]
    }

    fn open_branch(&mut self, location: Location, cx: &mut Context<Self>) {
        let key = nav_key(&location);
        let reading = subfolders(location, cx);
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let folders = reading.await;
                this.update(cx, |section, cx| {
                    if let Some(branch) = section.open.get_mut(&key) {
                        branch.folders = folders;
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        // The rows from before stay until the new ones are here.
        self.open.entry(key).or_default()._reading = Some(task);
        cx.notify();
    }
}

impl NavSection for Section {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        let places = self.places.read(cx);
        match self.kind {
            Kind::Home => {
                vec![NavNode::new("nav.home", "Home", IconName::Home).location(Location::Home)]
            }
            Kind::Pinned => {
                let rows = self.pinned_rows(places);
                let mut header = NavNode::header("nav.pinned", "Pinned", self.expanded, rows);
                header.takes_folders = true;
                vec![header]
            }
            Kind::Recent => {
                let rows = places.recent().iter().map(|recent| {
                    let id = format!("{RECENT}{}", recent.id);
                    let mut node = NavNode::new(id, recent.name.clone(), recent.icon.source())
                        .location(recent.location.clone());
                    node.description = Some(recent.location.to_string().into());
                    self.with_children(node, &recent.location)
                });
                let rows: Vec<NavNode> = rows.collect();
                if rows.is_empty() {
                    return Vec::new();
                }
                vec![NavNode::header(
                    self.kind.id(),
                    "Recent",
                    self.expanded,
                    rows,
                )]
            }
            Kind::ThisPc => {
                let rows = places.drives().iter().map(|drive| {
                    let id = format!("nav.drive:{}", drive.letter);
                    let mut node = NavNode::new(id, drive.name.clone(), drive.icon.source())
                        .location(drive.location.clone());
                    if let Some(space) = &drive.space {
                        node.meter = Some(space.used);
                        node.detail = Some(space.free.clone());
                        node.description = Some(space.description.clone());
                    } else if !drive.drive.connected {
                        let text = crate::places::NOT_CONNECTED;
                        node.detail = Some(text.into());
                        node.description = Some(text.into());
                    }
                    self.with_children(node, &drive.location)
                });
                vec![
                    NavNode::header("nav.thispc", "This PC", self.expanded, rows.collect())
                        .location(Location::ThisPc),
                ]
            }
        }
    }

    fn set_expanded(
        &mut self,
        id: &SharedString,
        expanded: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == self.kind.id() {
            self.expanded = expanded;
            AppState::update(cx, |state| {
                state.closed_sections.retain(|closed| closed != id.as_ref());
                if !expanded {
                    state.closed_sections.push(id.to_string());
                }
            });
        } else if let Some(group) = id.strip_prefix(GROUP) {
            if expanded {
                self.groups.insert(group.to_owned().into());
            } else {
                self.groups.remove(group);
            }
        } else if let Some(location) = self.find(id, cx) {
            if expanded {
                self.open_branch(location, cx);
            } else {
                self.open.remove(&nav_key(&location));
            }
        }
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
        if let Some(group) = id.strip_prefix(GROUP) {
            let is_open = self.groups.contains(group);
            self.set_expanded(id, !is_open, window, cx);
        } else if let Some(location) = self.find(id, cx) {
            if id.starts_with(RECENT) {
                self.places
                    .update(cx, |places, cx| places.worked_in(&location, cx));
            }
            pins::open(location, open_in, workbench, window, cx);
        }
    }

    fn move_row(
        &mut self,
        id: &SharedString,
        before: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) {
        if let Some(moved) = self.find(id, cx) {
            let before = before.and_then(|before| self.find(before, cx));
            pins::place(&[moved], before.as_ref(), cx);
        }
    }

    fn reveal(&mut self, keys: &[SharedString], window: &mut Window, cx: &mut Context<Self>) {
        if self.kind != Kind::ThisPc {
            return;
        }
        let Some(place) = Workbench::of(window, cx)
            .and_then(|workbench| workbench.read(cx).active_tab()?.location(cx))
        else {
            return;
        };
        // Everything above the current folder opens. The keys say the same without saying where it is.
        let above = std::iter::successors(place.parent(), Location::parent)
            .filter(|location| keys.contains(&nav_key(location)))
            .filter(|location| location.local().is_some());
        for location in above.collect::<Vec<_>>() {
            if !self.open.contains_key(&nav_key(&location)) {
                self.open_branch(location, cx);
            }
        }
        self.expanded = true;
        cx.notify();
    }

    fn menu(
        &mut self,
        id: &SharedString,
        workbench: &Entity<Workbench>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        let Some(location) = self.find(id, cx).filter(|_| id != self.kind.id()) else {
            return match self.kind {
                Kind::ThisPc => vec![network::map_drive_entry()],
                _ => Vec::new(),
            };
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
        let mut entries: Vec<MenuEntry> = vec![
            open("openinnewtab", "Open in new tab", OpenIn::Background),
            open("openinnewwindow", "Open in new window", OpenIn::NewWindow),
        ];
        let drives = self.places.read(cx).drives();
        entries.extend(network::disconnect_entry(&location, drives));
        let moves = match self.kind {
            Kind::Pinned => self.moves(id, cx),
            _ => Vec::new(),
        };
        let is_recent = id.starts_with(RECENT);
        let pinned = self.places.read(cx).is_pinned(&location);
        let at = location.clone();
        entries.push(MenuEntry::Separator);
        let (id, name, icon) = if pinned {
            ("unpin", "Unpin", IconName::Unpin)
        } else {
            ("pin", "Pin to navigation pane", IconName::Pin)
        };
        entries.push(
            MenuItem::new(id, name)
                .icon(icon)
                .on_choose(move |_, cx| pins::set_pinned(&at, !pinned, cx))
                .into(),
        );
        entries.extend(moves);
        if is_recent {
            let (places, at) = (self.places.clone(), location.clone());
            entries.push(
                MenuItem::new("removerecent", "Remove from Recent")
                    .on_choose(move |_, cx| {
                        places.update(cx, |places, cx| places.remove_recent(&at, cx));
                    })
                    .into(),
            );
        }
        if let Location::Local(path) = &location {
            let copied = path.clone();
            entries.push(
                MenuItem::new("copypath", "Copy as path")
                    .icon(IconName::CopyTo)
                    .on_choose(move |window, cx| {
                        copy_as_path(std::slice::from_ref(&copied), window, cx);
                    })
                    .into(),
            );
        }
        if let Some(more) = &Shared::of(cx).place_menu {
            let more = more(&location);
            if !more.is_empty() {
                entries.push(MenuEntry::Separator);
                entries.extend(more);
            }
        }
        if let Location::Local(path) = location {
            entries.push(MenuEntry::Separator);
            entries.push(
                MenuItem::new("properties", "Properties")
                    .icon(IconName::Info)
                    .on_choose(move |window, cx| show_properties(vec![path.clone()], window, cx))
                    .into(),
            );
        }
        entries
    }
}
