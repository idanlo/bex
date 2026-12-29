//! The S3 section of the navigation pane: the saved locations, and the folders in them as far as somebody opens them.

use std::{collections::HashMap, ops::ControlFlow};

use bex_core::{
    Location,
    backend::Backends,
    error::{Error, Result},
    job::Cancel,
    location::ConnId,
};
use bex_s3::{Action, Problem};
use bex_ui::IconName;
use bex_workbench::{
    AppSettings, AppState, MenuEntry, MenuItem, NavNode, NavSection, OpenIn, Workbench, nav_key,
};
use gpui::{App, Context, Entity, SharedString, Subscription, Task, Window};

use crate::{
    add_location, commands, edit_location, explain, remove_location, show_unread,
    state::{PATIENCE, PlacesEvent, S3Places, on_thread},
    trouble,
    watched::Reach,
};

const HEADER: &str = "nav.s3";
const ADD: &str = "nav.s3.add";
const UNREAD: &str = "nav.s3.unread";
const HIDDEN: &str = "S3 is hidden. Settings, S3 locations, shows it again.";
/// A folder with more folders than this is no help in a tree.
const MOST_FOLDERS: usize = 500;
/// Folders come mixed with objects, 1,000 to a request. Looking for more of them ends here.
const MOST_REQUESTS: usize = 10;

pub(crate) struct S3Section {
    places: Entity<S3Places>,
    /// The rows that were opened, by id.
    branches: HashMap<SharedString, Branch>,
    /// The way to where the current tab is. Rows open along it as they become known.
    revealing: Vec<SharedString>,
    _changes: Subscription,
}

/// What is inside a row.
struct Branch {
    expanded: bool,
    /// `None` until it is known.
    folders: Option<Vec<Folder>>,
    /// Stops the listing when it goes.
    loading: Option<(Cancel, Task<()>)>,
    /// Why the last listing failed: a word for the row, and a sentence for its tooltip.
    failed: Option<(SharedString, SharedString)>,
}

impl Drop for Branch {
    fn drop(&mut self) {
        if let Some((cancel, _)) = &self.loading {
            cancel.cancel();
        }
    }
}

#[derive(Clone)]
struct Folder {
    id: SharedString,
    name: SharedString,
    location: Location,
}

/// The id of a saved location's row. Names are unique, and people and tests know them, unlike ids.
fn row_id(name: &str) -> SharedString {
    format!("{HEADER}:{name}").into()
}

impl S3Section {
    pub fn new(places: Entity<S3Places>, cx: &mut Context<Self>) -> Self {
        let changes = cx.subscribe(&places, |section: &mut Self, places, event, cx| {
            match event {
                PlacesEvent::Saved(saved) => section.forget(&saved.conn, &places, cx),
                PlacesEvent::Removed(conn) => section.forget(conn, &places, cx),
                PlacesEvent::Reach | PlacesEvent::Fetching(_) => {}
            }
            cx.notify();
        });
        // Not every change of a state is an event: "Connecting…" shows up when it has taken a while.
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<AppSettings>(|_, cx| cx.notify())
            .detach();
        Self {
            places,
            branches: HashMap::new(),
            revealing: Vec::new(),
            _changes: changes,
        }
    }

    /// What was read with other settings, or under another name.
    fn forget(&mut self, conn: &ConnId, places: &Entity<S3Places>, cx: &App) {
        let names: Vec<SharedString> = places
            .read(cx)
            .connections()
            .connections
            .iter()
            .filter(|c| c.conn_id() != *conn)
            .map(|c| row_id(&c.name))
            .collect();
        self.branches.retain(|id, _| {
            names.iter().any(|name| {
                id == name
                    || id
                        .strip_prefix(&**name)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        });
    }

    fn locations(&self, cx: &App) -> Vec<Folder> {
        self.places
            .read(cx)
            .connections()
            .connections
            .iter()
            .map(|c| Folder {
                id: row_id(&c.name),
                name: c.name.clone().into(),
                location: c.location(),
            })
            .collect()
    }

    /// A row that is on the screen, or was.
    fn find(&self, id: &SharedString, cx: &App) -> Option<Folder> {
        let mut inside = self.branches.values().filter_map(|b| b.folders.as_ref());
        self.locations(cx)
            .into_iter()
            .find(|folder| folder.id == *id)
            .or_else(|| {
                inside
                    .find_map(|folders| folders.iter().find(|folder| folder.id == *id))
                    .cloned()
            })
    }

    fn node(&self, folder: &Folder, icon: IconName) -> NavNode {
        let branch = self.branches.get(&folder.id);
        let folders = branch.and_then(|branch| branch.folders.as_ref());
        let expanded = branch.is_some_and(|branch| branch.expanded);
        let mut node = NavNode::new(folder.id.clone(), folder.name.clone(), icon)
            .location(folder.location.clone());
        // No chevron on what is known to have nothing inside.
        node.expanded = folders
            .is_none_or(|folders| !folders.is_empty())
            .then_some(expanded);
        if let Some(folders) = folders.filter(|_| expanded) {
            node.children = folders
                .iter()
                .map(|folder| self.node(folder, IconName::Folder))
                .collect();
        }
        // A row that closes again without a word looks like a click that got lost.
        if let Some((word, why)) = branch.and_then(|branch| branch.failed.clone()) {
            node.detail = Some(word);
            node.description = Some(why);
        }
        node
    }

    fn location_node(&self, folder: &Folder, cx: &App) -> NavNode {
        let mut node = self.node(folder, IconName::Cloud);
        let places = self.places.read(cx);
        let Some(connection) = places.connection_of(&folder.location) else {
            return node;
        };
        match places.reach(&connection.conn_id()) {
            _ if places.is_busy(&connection.conn_id()) => {
                node.detail = Some(explain::in_short(Problem::Busy).into());
                node.description = Some(explain::BUSY.into());
            }
            // Something else was wrong with the last listing, such as a server that failed.
            Reach::Unknown | Reach::Online if node.detail.is_some() => {}
            Reach::Unknown | Reach::Online => {
                node.description = Some(describe(&connection));
            }
            Reach::Connecting(since) => {
                if since.elapsed() >= PATIENCE {
                    node.detail = Some("Connecting\u{2026}".into());
                }
                node.description = Some(describe(&connection));
            }
            Reach::Trouble(problem) => {
                let action = if connection.bucket.is_empty() {
                    Action::ListBuckets
                } else {
                    Action::List
                };
                let shown = places.s3.refused_certificate(&connection.conn_id());
                let (mut text, _) = explain::browsing(
                    problem,
                    (&connection, &places.connections()),
                    &connection.bucket,
                    action,
                    shown.as_deref(),
                    &*places.format,
                );
                if problem == Problem::Tls {
                    let evidence = places.s3.unencrypted(&connection.conn_id());
                    text = explain::not_encrypted(text, evidence.as_deref());
                }
                node.detail = Some(explain::in_short(problem).into());
                node.description = Some(text.into());
                node.unavailable = true;
            }
        }
        node
    }

    /// Opens a row, and reads what is inside if that isn't known or could be old.
    fn open(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        let branch = self.branches.entry(folder.id.clone()).or_insert(Branch {
            expanded: true,
            folders: None,
            loading: None,
            failed: None,
        });
        branch.expanded = true;
        if branch.loading.is_some() {
            return;
        }
        branch.failed = None;
        let cancel = Cancel::new();
        let backends = self.places.read(cx).backends.clone();
        let (parent, stop) = (folder.clone(), cancel.clone());
        let reading = on_thread(move || folders(&backends, &parent, &stop));
        let id = folder.id.clone();
        let task = cx.spawn(async move |section, cx| {
            let result = reading.await;
            section
                .update(cx, |section, cx| section.opened(&id, result, cx))
                .ok();
        });
        branch.loading = Some((cancel, task));
        cx.notify();
    }

    fn opened(&mut self, id: &SharedString, result: Result<Vec<Folder>>, cx: &mut Context<Self>) {
        let failed = result
            .as_ref()
            .err()
            .and_then(|error| self.why_not(id, error, cx));
        let Some(branch) = self.branches.get_mut(id) else {
            return;
        };
        branch.loading = None;
        branch.failed = failed;
        match result {
            Ok(folders) => branch.folders = Some(folders),
            Err(error) => {
                log::info!("can't list the folders of {id}: {error}");
                // The row says why. What was there before stays.
                if branch.folders.is_none() {
                    branch.expanded = false;
                }
            }
        }
        self.continue_reveal(cx);
        cx.notify();
    }

    fn why_not(
        &self,
        id: &SharedString,
        error: &Error,
        cx: &App,
    ) -> Option<(SharedString, SharedString)> {
        let folder = self.find(id, cx).filter(|_| !error.is_cancelled())?;
        let word = Problem::of(error).map_or("Can't open", explain::in_short);
        let why = trouble(error, &folder.location, Action::List, cx)
            .map_or_else(|| error.to_string().into(), |trouble| trouble.text);
        Some((word.into(), why))
    }

    fn continue_reveal(&mut self, cx: &mut Context<Self>) {
        // The first one is the place itself, and its own folders stay as they are.
        let Some((_, outer)) = self.revealing.split_first() else {
            return;
        };
        let known = self.locations(cx).into_iter().chain(
            self.branches
                .values()
                .filter_map(|branch| branch.folders.clone())
                .flatten(),
        );
        let next = known
            .filter(|folder| outer.contains(&nav_key(&folder.location)))
            .find(|folder| {
                self.branches
                    .get(&folder.id)
                    .is_none_or(|branch| !branch.expanded)
            });
        match next {
            Some(folder) => self.open(&folder, cx),
            None if self.branches.values().all(|b| b.loading.is_none()) => self.revealing.clear(),
            None => {}
        }
    }

    fn try_again(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(folder) = self.find(id, cx) {
            self.open(&folder, cx);
        }
    }
}

/// Opens or closes the whole section, for the next start too.
fn set_open(open: bool, cx: &mut App) {
    AppState::update(cx, |state| {
        state.closed_sections.retain(|id| id != HEADER);
        if !open {
            state.closed_sections.push(HEADER.into());
        }
    });
}

/// Takes the section away, and says where it can be brought back: nothing on the screen does any more.
fn hide(cx: &mut App) {
    AppSettings::update(cx, |settings| settings.show_s3 = false);
    commands::note(HIDDEN, cx);
}

/// "releases/2026/ in the bucket build-artifacts at s3.company.local:9000", for the tooltip.
fn describe(connection: &bex_settings::Connection) -> SharedString {
    let host = connection
        .endpoint
        .as_deref()
        .and_then(crate::form::host_and_port)
        .unwrap_or_default();
    match (connection.bucket.as_str(), connection.prefix.as_str()) {
        ("", _) => format!("All buckets at {host}"),
        (bucket, "") => format!("The bucket {bucket} at {host}"),
        (bucket, prefix) => format!("{prefix} in the bucket {bucket} at {host}"),
    }
    .into()
}

/// The folders in a folder, or the buckets of an account. Blocks.
fn folders(backends: &Backends, parent: &Folder, cancel: &Cancel) -> Result<Vec<Folder>> {
    let backend = backends.for_location(&parent.location)?;
    let mut found = Vec::new();
    let mut requests = 0;
    backend.list(&parent.location, cancel, &mut |entries| {
        for entry in entries.iter().filter(|entry| entry.kind.is_container()) {
            if let Some(location) = parent.location.child(&entry.name, entry.kind) {
                let name = entry.name.display();
                found.push(Folder {
                    id: format!("{}/{name}", parent.id).into(),
                    name: name.to_string().into(),
                    location,
                });
            }
        }
        requests += 1;
        if requests >= MOST_REQUESTS || found.len() >= MOST_FOLDERS {
            log::info!("the tree shows only some of the folders in {}", parent.id);
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })?;
    Ok(found)
}

impl NavSection for S3Section {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        if !AppSettings::get(cx).show_s3 {
            return Vec::new();
        }
        let mut rows: Vec<NavNode> = self
            .locations(cx)
            .iter()
            .map(|folder| self.location_node(folder, cx))
            .collect();
        if let Some(what) = self.places.read(cx).unread() {
            // Where the locations were.
            let mut row = NavNode::new(UNREAD, "Locations couldn't be read", IconName::Warning);
            row.description =
                Some(format!("{}. {}", explain::UNREAD, explain::unread(&what)).into());
            rows.insert(0, row);
        }
        rows.push(NavNode::new(ADD, "Add S3 location\u{2026}", IconName::Add));
        let closed = AppState::get(cx)
            .closed_sections
            .iter()
            .any(|id| id == HEADER);
        vec![NavNode::header(HEADER, "S3", !closed, rows)]
    }

    fn set_expanded(
        &mut self,
        id: &SharedString,
        expanded: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == HEADER {
            set_open(expanded, cx);
        } else if expanded {
            if let Some(folder) = self.find(id, cx) {
                self.open(&folder, cx);
            }
        } else if let Some(branch) = self.branches.get_mut(id) {
            branch.expanded = false;
            if let Some((cancel, _)) = branch.loading.take() {
                cancel.cancel();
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
        if id == ADD {
            // The dialog reads what this section is part of, once this is done.
            window.defer(cx, add_location);
            return;
        }
        if id == UNREAD {
            window.defer(cx, show_unread);
            return;
        }
        if let Some(folder) = self.find(id, cx) {
            workbench.update(cx, |workbench, cx| {
                workbench.open_location(folder.location, None, open_in, window, cx);
            });
        }
    }

    fn reveal(&mut self, keys: &[SharedString], _: &mut Window, cx: &mut Context<Self>) {
        let mine = self
            .locations(cx)
            .iter()
            .any(|folder| keys.contains(&nav_key(&folder.location)));
        if mine && AppSettings::get(cx).show_s3 {
            set_open(true, cx);
            self.revealing = keys.to_vec();
            self.continue_reveal(cx);
            cx.notify();
        }
    }

    fn menu(
        &mut self,
        id: &SharedString,
        workbench: &Entity<Workbench>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        if id == HEADER || id == ADD {
            return vec![
                MenuItem::new("adds3location", "Add S3 location\u{2026}")
                    .icon(IconName::Add)
                    .on_choose(add_location)
                    .into(),
                MenuEntry::Separator,
                MenuItem::new("hides3", "Hide S3")
                    .on_choose(|_, cx| hide(cx))
                    .into(),
            ];
        }
        let Some(folder) = self.find(id, cx) else {
            return Vec::new();
        };
        let location = folder.location.clone();
        let workbench = workbench.downgrade();
        let mut entries: Vec<MenuEntry> = vec![
            MenuItem::new("openinnewtab", "Open in new tab")
                .icon(IconName::OpenNew)
                .on_choose(move |window, cx| {
                    let location = location.clone();
                    workbench
                        .update(cx, |workbench, cx| {
                            workbench.open_location(location, None, OpenIn::NewTab, window, cx);
                        })
                        .ok();
                })
                .into(),
        ];
        let places = self.places.read(cx);
        let own = places
            .connections()
            .connections
            .iter()
            .find(|c| row_id(&c.name) == *id)
            .cloned();
        let is_out_of_reach = own
            .as_ref()
            .is_some_and(|c| matches!(places.reach(&c.conn_id()), Reach::Trouble(_)));
        let failed = self.branches.get(id).is_some_and(|b| b.failed.is_some());
        if is_out_of_reach || failed {
            let (section, id) = (cx.weak_entity(), id.clone());
            entries.push(
                MenuItem::new("tryagain", "Try again")
                    .icon(IconName::Refresh)
                    .on_choose(move |_, cx| {
                        section
                            .update(cx, |section, cx| section.try_again(&id, cx))
                            .ok();
                    })
                    .into(),
            );
        }
        if matches!(&folder.location, Location::S3 { bucket, .. } if !bucket.is_empty()) {
            let location = folder.location.clone();
            entries.push(MenuEntry::Separator);
            entries.push(
                MenuItem::new("copyuri", "Copy S3 URI")
                    .icon(IconName::Link)
                    .on_choose(move |_, cx| {
                        commands::copy_addresses(std::slice::from_ref(&location), cx);
                    })
                    .into(),
            );
        }
        if let Some(connection) = own {
            let (edited, removed) = (connection.conn_id(), connection.conn_id());
            let start = connection.location();
            entries.push(MenuEntry::Separator);
            entries.push(
                MenuItem::new("edit", "Edit\u{2026}")
                    .icon(IconName::Rename)
                    .on_choose(move |window, cx| edit_location(&edited, window, cx))
                    .into(),
            );
            entries.push(
                MenuItem::new("remove", "Remove\u{2026}")
                    .icon(IconName::Delete)
                    .on_choose(move |window, cx| remove_location(&removed, window, cx))
                    .into(),
            );
            entries.push(MenuEntry::Separator);
            // The certificates that are trusted there are in it, each with "Forget".
            entries.push(
                MenuItem::new("properties", "Properties")
                    .icon(IconName::Info)
                    .on_choose(move |window, cx| crate::show_properties(&start, window, cx))
                    .into(),
            );
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use bex_core::backend::Backends;
    use bex_platform::Services;
    use bex_settings::{Connections, Store};
    use bex_workbench::{Command, CommandScope};
    use gpui::{AppContext as _, TestAppContext};

    use super::*;
    use crate::state::{Setup, places};

    fn start(cx: &mut TestAppContext, connections: Connections) {
        let services = Services::fallback();
        let store = Store::in_memory(connections);
        let setup = Setup {
            s3: bex_s3::S3::new(store.clone(), services.secrets.clone()),
            store,
            format: services.format.clone(),
            backends: Backends::new(),
        };
        cx.update(|cx| {
            bex_ui::Theme::init(bex_ui::ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            crate::init(setup, cx);
        });
    }

    #[gpui::test]
    fn a_closed_section_stays_closed(cx: &mut TestAppContext) {
        start(cx, Connections::default());
        let is_open = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                // A new one, as after the next start.
                let section = cx.new(|cx| S3Section::new(places(cx), cx));
                section.read(cx).nodes(cx)[0].expanded
            })
        };
        assert_eq!(is_open(cx), Some(true));
        let mut window = cx.add_empty_window();
        window.update(|window, cx| {
            let section = cx.new(|cx| S3Section::new(places(cx), cx));
            section.update(cx, |section, cx| {
                section.set_expanded(&HEADER.into(), false, window, cx);
            });
        });
        assert_eq!(is_open(cx), Some(false));
    }

    #[gpui::test]
    fn who_does_not_want_s3_hides_it(cx: &mut TestAppContext) {
        start(cx, Connections::default());
        let section = cx.update(|cx| cx.new(|cx| S3Section::new(places(cx), cx)));
        let rows = |cx: &mut TestAppContext| cx.update(|cx| section.read(cx).nodes(cx).len());
        let can_add = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let command = Command::find("s3.add_location", cx).expect("the command");
                let scope = CommandScope::default();
                command.availability(&scope, cx).is_enabled()
            })
        };
        assert_eq!((rows(cx), can_add(cx)), (1, true));
        cx.update(hide);
        assert_eq!((rows(cx), can_add(cx)), (0, false));
        cx.update(|cx| AppSettings::update(cx, |settings| settings.show_s3 = true));
        assert_eq!((rows(cx), can_add(cx)), (1, true));
    }
}
