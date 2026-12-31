//! The context menus of the list (ux-spec.md, section 12), and Windows' own behind "Show more options".

use std::sync::Arc;

use bex_core::{Location, entry::Kind, path::LocalPath};
use bex_platform::{App as Program, IconOf, MenuChoice, MenuTarget, NewContent, NewItem, OpenAs};
use bex_ui::{IconName, IconSource};
use bex_workbench::{
    Command, CommandScope, MenuEntry, MenuItem, MenuItemKind, MenuOptions, Placement, SelectedItem,
    TabItem as _, Workbench, actions::ShowContextMenu, show_menu,
};
use futures::{FutureExt as _, channel::oneshot};
use gpui::{App, Context, MouseDownEvent, MouseUpEvent, Pixels, Point, Task, Window, point, px};

use crate::{
    commands::{command_entries, group_by, owner_of, sort_choices, view_choices},
    icons::IconHandle,
    network::disconnect_entry,
    shared::{Shared, menu_icon_size},
    tab::{FilesTab, is_archive_file},
    work::Then,
};

/// Programs that can be started with other rights.
const PROGRAMS: [&str; 5] = ["exe", "msi", "bat", "cmd", "ps1"];

fn extension(item: &SelectedItem) -> String {
    String::from_utf8_lossy(item.entry.name.as_ref().extension()).to_lowercase()
}

fn separator(entries: &mut Vec<MenuEntry>) {
    if !matches!(entries.last(), None | Some(MenuEntry::Separator)) {
        entries.push(MenuEntry::Separator);
    }
}

impl FilesTab {
    /// The right button selects when it goes down. The menu opens when it comes up.
    pub(crate) fn right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.typed.forget();
        self.hide_tip(cx);
        self.right_button = true;
        if self.ready().is_none() {
            return;
        }
        if let Some(section) = self.header_at(event.position) {
            return self.header_right_down(section, cx);
        }
        let row = self.row_at(event.position);
        self.change_selection(cx, |selection, snapshot| match row {
            Some(row) => {
                let selected = snapshot
                    .slot(row)
                    .is_some_and(|slot| selection.contains(slot));
                if selected {
                    selection.focus_row(snapshot, row);
                } else {
                    selection.select(snapshot, row);
                }
            }
            None => selection.clear(),
        });
    }

    pub(crate) fn right_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loading = self.listing.is_some() && self.ready().is_none();
        if !std::mem::take(&mut self.right_button) || loading {
            return;
        }
        self.menu_at = event.position;
        if let Some(section) = self.header_at(event.position) {
            return self.open_group_menu(section, false, window, cx);
        }
        if event.modifiers.shift {
            self.show_more_options(true, window, cx);
        } else {
            self.open_menu(false, window, cx);
        }
    }

    /// Shift+F10 and the Menu key: at the focused item if it is on the screen, otherwise at the top of the list.
    pub(crate) fn menu_key(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.listing.is_none() {
            self.menu_at = self.page.menu_at();
            return self.open_menu(true, window, cx);
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let bounds = listing.scroll.0.borrow().base_handle.bounds();
        if let Some(section) = listing.focused_header() {
            let header = self.header_bounds(section);
            let in_sight = header
                .filter(|at| at.bottom() > bounds.top() && at.top() < bounds.bottom())
                .map(|at| point(at.left() + px(12.), at.bottom()));
            self.menu_at =
                in_sight.unwrap_or_else(|| point(bounds.left() + px(12.), bounds.top() + px(12.)));
            return self.open_group_menu(section, true, window, cx);
        }
        let row = listing.selection.focused_row(&listing.snapshot);
        let row = row
            .filter(|_| !listing.selection.is_empty())
            .and_then(|row| self.row_bounds(row))
            .filter(|row| row.bottom() > bounds.top() && row.top() < bounds.bottom());
        self.menu_at = match row {
            Some(row) if listing.lines.cells.is_some() => row.center(),
            Some(row) => point(row.left() + px(36.), row.bottom()),
            None => point(bounds.left() + px(12.), bounds.top() + px(12.)),
        };
        self.open_menu(true, window, cx);
    }

    pub(crate) fn open_menu(
        &mut self,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = cx.weak_entity();
        // The commands ask the tab whether they are possible, so this can't happen while it is being changed.
        window.defer(cx, move |window, cx| {
            let Some(tab) = tab.upgrade() else {
                return;
            };
            let Some(workbench) = tab.read(cx).workbench.upgrade() else {
                return;
            };
            let mut scope = workbench.read(cx).command_scope(window, cx);
            if tab.read(cx).behind.is_some() {
                scope.tab = Some(Box::new(tab.clone()));
            }
            let on_page = tab.read(cx).listing.is_none();
            let entries = tab.update(cx, |tab, cx| tab.menu_items(cx));
            let entries = match entries {
                Some(items) if on_page => thing_menu(&tab, &items, &scope, cx),
                Some(items) => item_menu(&tab, &items, &scope, cx),
                None if on_page => return, // nothing can be done beside the tiles
                None => empty_space_menu(&scope, cx),
            };
            let options = MenuOptions {
                name: "Context menu".into(),
                placement: Placement::At(tab.read(cx).menu_at),
                by_keyboard,
            };
            show_menu(entries, options, window, cx);
        });
    }

    /// What the menu is about. `None` for the empty space.
    fn menu_items(&self, cx: &App) -> Option<Vec<SelectedItem>> {
        let selection = self.selection(cx);
        if selection.is_empty() {
            return None;
        }
        // One is enough to know what the menu is about, unless they could all be archives.
        Some(if selection.count > 200 {
            selection.focused.into_iter().collect()
        } else {
            selection.items()
        })
    }

    /// Windows' own menu, where the last one was.
    pub(crate) fn show_more_options(
        &mut self,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.chosen_paths(cx);
        let target = if paths.is_empty() {
            let Some(folder) = self.place().local().cloned() else {
                return;
            };
            MenuTarget::Background(folder)
        } else {
            MenuTarget::Items(paths)
        };
        let scale = window.scale_factor();
        let at: Point<Pixels> = window.bounds().origin + self.menu_at;
        let on_screen = |pixels: Pixels| (f32::from(pixels) * scale).round() as i32;
        let (reply, chosen) = oneshot::channel();
        Shared::of(cx).services.platform.shell.show_menu(
            target,
            on_screen(at.x),
            on_screen(at.y),
            extended,
            Box::new(move |choice| _ = reply.send(choice)),
        );
        cx.spawn(async move |this, cx| {
            let Ok(chosen) = chosen.await else {
                return;
            };
            this.update(cx, |tab, cx| match chosen {
                Ok(MenuChoice::Ours(verb)) => {
                    tab.in_window(cx, move |tab, window, cx| tab.do_verb(&verb, window, cx));
                }
                Ok(MenuChoice::Nothing | MenuChoice::Done) => {
                    // Whatever it did shows by itself where the folder is watched.
                    if let Some(listing) = tab.ready().filter(|listing| listing.unwatched) {
                        listing.dir.refresh();
                    }
                }
                Err(error) => log::warn!("no menu from Windows: {error}"),
            })
            .ok();
        })
        .detach();
    }

    /// Something was chosen in Windows' menu that Bex does itself.
    fn do_verb(&mut self, verb: &str, window: &mut Window, cx: &mut Context<Self>) {
        use bex_platform::FileIntent;
        match verb {
            "cut" => self.copy_files(FileIntent::Cut, window, cx),
            "copy" => self.copy_files(FileIntent::Copy, window, cx),
            "paste" => {
                if let Some(folder) = self.writable().cloned() {
                    self.paste(folder, window, cx);
                }
            }
            "delete" => self.delete(false, window, cx),
            "rename" => self.start_rename(window, cx),
            "properties" => self.properties(window, cx),
            "open" | "explore" => self.open_selected(bex_workbench::OpenIn::Here, window, cx),
            other => log::info!("Windows' command “{other}” is not one of Bex's yet"),
        }
    }

    /// Alt+Enter: Windows' own Properties, of what is selected or of the folder.
    pub(crate) fn properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut paths = self.chosen_paths(cx);
        if paths.is_empty() {
            paths.extend(self.place().local().cloned());
        }
        show_properties(paths, window, cx);
    }

    /// Makes a file of a type from the "New" menu, and starts editing its name.
    pub(crate) fn new_file(&mut self, item: &NewItem, window: &mut Window, cx: &mut Context<Self>) {
        use bex_ops::{OnConflict, Request};
        let Some(folder) = self.writable().cloned() else {
            return;
        };
        let name = bex_core::Name::from(item.file_name.as_str());
        let content = match &item.content {
            NewContent::Empty => {
                let request = Request::new_file(folder, name).on_conflict(OnConflict::KeepBoth);
                return self.start(request, Then::Edit, window, cx);
            }
            content => content.clone(),
        };
        let called = name.clone();
        let read = move || {
            let bytes = match content {
                NewContent::Bytes(bytes) => bytes,
                NewContent::CopyOf(file) => {
                    std::fs::read(file.to_path_buf()).map_err(bex_core::Error::from)?
                }
                NewContent::Empty => Vec::new(),
            };
            Ok((name, bytes))
        };
        self.make_file(folder, &called, read, window, cx);
    }

    /// Makes a file with the name and the content that `read` gives, and starts editing its name. `read` may block, and
    /// until it is done the file is spoken of as `called`.
    pub(crate) fn make_file(
        &mut self,
        folder: Location,
        called: &bex_core::Name,
        read: impl FnOnce() -> bex_core::error::Result<(bex_core::Name, Vec<u8>)> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use bex_ops::JobKind;
        let services = &Shared::of(cx).services;
        let backends = services.backends.clone();
        let into = folder.clone();
        let item = folder.child(called, Kind::File).unwrap_or(folder.clone());
        let make = move |job: &bex_ops::External| {
            let (name, bytes) = read()?;
            job.ctl().checkpoint()?; // it may have been cancelled meanwhile
            let at = match write_new(&into, &name, &bytes) {
                Err(error) if error.kind() == bex_core::ErrorKind::AccessDenied => {
                    job.problem(&into, error); // it is the folder that nobody may change
                    return Ok(());
                }
                at => at?,
            };
            let entry = backends.for_location(&at)?.stat(&at)?;
            job.made(&at, &entry);
            job.ctl().stats.add_total(1, 0);
            job.ctl().stats.add_items(1);
            Ok(())
        };
        let job = services
            .ops
            .run(JobKind::NewFile, vec![item], Some(folder), make);
        self.follow(job, Then::Edit, window, cx);
    }
}

/// Windows' own Properties.
pub(crate) fn show_properties(paths: Vec<LocalPath>, window: &Window, cx: &App) {
    if paths.is_empty() {
        return;
    }
    let shell = &Shared::of(cx).services.platform.shell;
    shell.properties(
        owner_of(window),
        paths,
        Box::new(|shown| {
            if let Err(error) = shown {
                log::warn!("no properties: {error}");
            }
        }),
    );
}

/// Writes a file under a name that is free. Blocks.
fn write_new(
    folder: &Location,
    name: &bex_core::Name,
    bytes: &[u8],
) -> bex_core::error::Result<Location> {
    use std::io::Write as _;
    for attempt in 0..1000 {
        let name = if attempt == 0 {
            name.clone()
        } else {
            bex_ops::numbered(name, false, attempt)
        };
        let Some(Location::Local(path)) = folder.child(&name, Kind::File) else {
            break;
        };
        match std::fs::File::create_new(path.to_path_buf()) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    drop(file);
                    std::fs::remove_file(path.to_path_buf()).ok(); // no half file, as when the disk is full
                    return Err(error.into());
                }
                return Ok(Location::Local(path));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(bex_core::Error::other("There is no free name for the file"))
}

/// The items at the top, with their icons above their names.
fn verbs(ids: &[&str], scope: &CommandScope, cx: &App) -> Vec<MenuItem> {
    ids.iter()
        .filter_map(|id| MenuItem::command(id, scope, cx))
        .collect()
}

/// The menu of a drive, a pinned folder or a recent file on Home (ux-spec.md, section 8).
fn thing_menu(
    tab: &gpui::Entity<FilesTab>,
    items: &[SelectedItem],
    scope: &CommandScope,
    cx: &App,
) -> Vec<MenuEntry> {
    let Some(item) = items.first() else {
        return Vec::new();
    };
    let mut entries = command_entries(&["files.open"], scope, cx);
    if item.entry.kind.is_container() {
        entries.extend(command_entries(
            &[
                "files.open_in_new_tab",
                "files.open_in_new_window",
                "-",
                "terminal.open_here",
                "storage.show",
            ],
            scope,
            cx,
        ));
        separator(&mut entries);
        entries.push(pin(item, cx));
        let drives = Shared::of(cx).places.read(cx).drives();
        entries.extend(disconnect_entry(&item.location, drives));
    } else {
        if Shared::of(cx).quick_look.is_some() {
            entries.extend(command_entries(&["files.quick_look"], scope, cx));
        }
        entries.push(open_with(tab, item, cx));
        entries.push(open_file_location(tab, &item.location));
        separator(&mut entries);
    }
    entries.extend(command_entries(
        &[
            "files.copy_path",
            "files.properties",
            "-",
            // Eject and the name of a drive are in here.
            "files.more_options",
        ],
        scope,
        cx,
    ));
    entries
}

fn open_file_location(tab: &gpui::Entity<FilesTab>, file: &Location) -> MenuEntry {
    let (tab, file) = (tab.downgrade(), file.clone());
    MenuItem::new("openfilelocation", "Open file location")
        .icon(IconName::Folder)
        .on_choose(move |_, cx| {
            if let Some(folder) = file.parent() {
                let name = file.file_name();
                tab.update(cx, |tab, cx| tab.go(folder, name, cx)).ok();
            }
        })
        .into()
}

fn item_menu(
    tab: &gpui::Entity<FilesTab>,
    items: &[SelectedItem],
    scope: &CommandScope,
    cx: &App,
) -> Vec<MenuEntry> {
    let several = tab.read(cx).selection(cx).count > 1;
    let single = items.first().filter(|_| !several);
    let in_archive = matches!(tab.read(cx).place(), Location::Archive { .. });
    let in_s3 = crate::commands::in_s3(scope, cx);
    let mut entries = Vec::new();
    if in_archive {
        entries.push(MenuEntry::IconRow(verbs(&["files.copy"], scope, cx)));
        separator(&mut entries);
    } else {
        let mut row = verbs(
            &[
                "files.cut",
                "files.copy",
                "files.rename",
                "files.share",
                "files.delete",
            ],
            scope,
            cx,
        );
        let into = single.filter(|item| item.entry.kind.is_container());
        if let Some(folder) = into
            && tab.read(cx).can_paste(&folder.location, cx)
        {
            let (tab, folder) = (tab.downgrade(), folder.location.clone());
            let paste = MenuItem::new("paste", "Paste")
                .icon(IconName::Paste)
                .on_choose(move |window, cx| {
                    let folder = folder.clone();
                    tab.update(cx, |tab, cx| tab.paste(folder, window, cx)).ok();
                });
            row.insert(2.min(row.len()), paste);
        }
        entries.push(MenuEntry::IconRow(row));
        separator(&mut entries);
    }
    entries.extend(command_entries(&["files.open"], scope, cx));
    if let Some(item) = single.filter(|_| tab.read(cx).shows_results()) {
        entries.push(open_file_location(tab, &item.location));
    }
    if let Some(item) = single {
        if item.entry.kind.is_container() {
            entries.extend(command_entries(
                &["files.open_in_new_tab", "files.open_in_new_window"],
                scope,
                cx,
            ));
            separator(&mut entries);
            entries.push(pin(item, cx));
            entries.extend(command_entries(
                if in_s3 {
                    &["storage.show"]
                } else {
                    &["terminal.open_here", "storage.show"]
                },
                scope,
                cx,
            ));
        } else {
            if PROGRAMS.contains(&extension(item).as_str()) {
                let run = ["files.run_as_administrator"];
                entries.extend(command_entries(&run, scope, cx));
            }
            if Shared::of(cx).quick_look.is_some() && tab.read(cx).behind.is_none() {
                entries.extend(command_entries(&["files.quick_look"], scope, cx));
            }
            if !in_archive && !in_s3 {
                entries.push(open_with(tab, item, cx));
            }
        }
    }
    let archives = !items.is_empty()
        && items
            .iter()
            .all(|item| is_archive_file(&item.entry.name, item.entry.kind));
    if in_archive || archives {
        separator(&mut entries);
        let ids: &[&str] = match (in_archive, several) {
            (true, _) => &["files.extract_to"],
            (false, true) => &["files.extract_here", "files.extract_all"],
            (false, false) => &[
                "files.extract_here",
                "files.extract_all",
                "files.extract_to",
            ],
        };
        entries.extend(command_entries(ids, scope, cx));
    }
    if in_s3 {
        separator(&mut entries);
        let ids = ["files.download", "files.download_to"];
        entries.extend(command_entries(&ids, scope, cx));
        separator(&mut entries);
        entries.extend(theirs(scope, cx));
    } else if !in_archive {
        separator(&mut entries);
        entries.extend(command_entries(
            &[
                "files.compress",
                "files.copy_path",
                "files.copy_network_path",
                "files.properties",
                "-",
                "files.more_options",
            ],
            scope,
            cx,
        ));
    }
    entries
}

/// What the owner of S3 has for the menu of its places.
fn theirs(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let elsewhere = Shared::of(cx).elsewhere.as_ref();
    elsewhere.map_or_else(Vec::new, |elsewhere| elsewhere.menu_entries(scope, cx))
}

fn pin(item: &SelectedItem, cx: &App) -> MenuEntry {
    let pinned = Shared::of(cx).places.read(cx).is_pinned(&item.location);
    let (id, name, icon) = if pinned {
        ("unpin", "Unpin from navigation pane", IconName::Unpin)
    } else {
        ("pin", "Pin to navigation pane", IconName::Pin)
    };
    let at = item.location.clone();
    MenuItem::new(id, name)
        .icon(icon)
        .on_choose(move |_, cx| {
            crate::pins::set_pinned(&at, !pinned, cx);
        })
        .into()
}

/// "Open with": the programs Windows suggests, with their icons. Both are asked for when the menu opens, and the submenu
/// shows once the programs are there. An icon that takes longer comes into its place later.
fn open_with(tab: &gpui::Entity<FilesTab>, item: &SelectedItem, cx: &App) -> MenuEntry {
    let size = menu_icon_size(tab.read(cx).scale);
    let (tab, at) = (tab.downgrade(), item.location.clone());
    let apps = programs(extension(item).as_str().into(), size, cx).shared();
    let entries = move |_: &mut Window, cx: &mut App| {
        let (tab, at, apps) = (tab.clone(), at.clone(), apps.clone());
        cx.spawn(async move |_| {
            let entry = |id: String, name: String, how: OpenAs| {
                let (tab, at) = (tab.clone(), at.clone());
                MenuItem::new(id, name).on_choose(move |window, cx| {
                    let (at, how) = (at.clone(), how.clone());
                    tab.update(cx, |tab, cx| tab.open_file(at, how, window, cx))
                        .ok();
                })
            };
            let mut entries: Vec<MenuEntry> = apps
                .await
                .into_iter()
                .enumerate()
                .map(|(index, (app, icon))| {
                    entry(
                        format!("openwith:{index}"),
                        app.name.clone(),
                        OpenAs::With(app),
                    )
                    .icon_later(move || icon.source())
                    .into()
                })
                .collect();
            separator(&mut entries);
            let choose = entry(
                "openwith.choose".into(),
                "Choose another app".into(),
                OpenAs::Choose,
            );
            entries.push(choose.into());
            entries
        })
    };
    MenuItem::new("openwith", "Open with")
        .icon(IconName::OpenWith)
        .kind(MenuItemKind::LazySubmenu(std::rc::Rc::new(entries)))
        .into()
}

/// The programs for a type, each with its icon, which may still be on its way. The icons stay with those of the lists.
pub(crate) fn programs(
    extension: Arc<str>,
    size: u32,
    cx: &App,
) -> Task<Vec<(Program, IconHandle)>> {
    let shared = Shared::of(cx);
    let (shell, icons) = (shared.services.platform.shell.clone(), shared.icons.clone());
    let (reply, apps) = oneshot::channel();
    shell.apps_for(extension, Box::new(move |apps| _ = reply.send(apps)));
    cx.spawn(async move |cx| {
        let apps = apps.await.ok().and_then(Result::ok).unwrap_or_default();
        icons.update(cx, |icons, _| {
            let with_icon = |app: Program| {
                let icon = icons.get(app.icon.clone(), size);
                (app, icon)
            };
            apps.into_iter().map(with_icon).collect()
        })
    })
}

fn empty_space_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let submenu = |id: &'static str, name: &'static str, icon: IconName, entries| {
        MenuItem::new(id, name)
            .icon(icon)
            .kind(MenuItemKind::Submenu(entries))
            .into()
    };
    let mut entries: Vec<MenuEntry> = vec![
        submenu(
            "view",
            "View",
            IconName::View,
            view_choices(scope, None, cx),
        ),
        submenu("sort", "Sort by", IconName::Sort, sort_choices(scope, cx)),
        group_by(scope, cx),
        MenuEntry::Separator,
    ];
    entries.extend(command_entries(&["files.paste", "files.undo"], scope, cx));
    let new = new_menu(scope, cx);
    if !new.is_empty() {
        separator(&mut entries);
        entries.push(submenu("new", "New", IconName::Add, new));
    }
    separator(&mut entries);
    let in_archive = crate::commands::tab_of(scope)
        .is_some_and(|tab| matches!(tab.read(cx).place(), Location::Archive { .. }));
    if in_archive {
        entries.extend(command_entries(&["files.extract_all"], scope, cx));
    }
    if crate::commands::in_s3(scope, cx) {
        let ids = [
            "files.upload_files",
            "files.upload_folder",
            "-",
            "storage.show",
        ];
        entries.extend(command_entries(&ids, scope, cx));
        separator(&mut entries);
        entries.extend(theirs(scope, cx));
        return entries;
    }
    entries.extend(command_entries(
        &[
            "terminal.open_here",
            "storage.show",
            "files.copy_path",
            "files.copy_network_path",
            "-",
            "files.properties",
            "-",
            "files.more_options",
        ],
        scope,
        cx,
    ));
    entries
}

/// "Folder": under "New" the rest of the command's name is said already.
fn new_folder(scope: &CommandScope, cx: &App) -> Option<MenuItem> {
    let command = Command::find("files.new_folder", cx)?;
    let availability = command.availability(scope, cx);
    let item = MenuItem::new("newfolder", "Folder")
        .icon(IconName::NewFolder)
        .shortcut(command.shortcut())
        .disabled(!availability.is_enabled());
    let item = match availability.reason() {
        Some(reason) => item.disabled_because(reason),
        None => item,
    };
    Some(item.on_choose(move |window, cx| Workbench::run(command.action(), window, cx)))
}

/// What Windows shows for such a file, or the drawn icon as long as it has not answered. [`Shared::fetch_new_icons`] has
/// asked for it.
pub(crate) fn new_icon(of: &IconOf, drawn: IconName, scale: f32, cx: &App) -> IconSource {
    let icons = Shared::of(cx).icons.read(cx);
    let known = icons.arrived_icon(of, menu_icon_size(scale));
    known.unwrap_or_else(|| drawn.into())
}

/// "New": a folder, and every type of file that Windows offers.
pub(crate) fn new_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let folder = new_folder(scope, cx);
    // Windows' templates are files on this PC, for folders on it.
    let on_this_pc = |tab: &gpui::Entity<FilesTab>| {
        let place = tab.read(cx).writable();
        place.and_then(Location::local).is_some()
    };
    let Some(tab) = scope.tab_as::<FilesTab>().filter(on_this_pc) else {
        return folder.map(Into::into).into_iter().collect();
    };
    let scale = tab.read(cx).scale;
    let icon = |of, drawn| new_icon(&of, drawn, scale, cx);
    let folder = folder.map(|item| item.icon(icon(IconOf::Folder, IconName::NewFolder)));
    let mut entries: Vec<MenuEntry> = folder.map(Into::into).into_iter().collect();
    separator(&mut entries);
    for item in Shared::of(cx).new_items.iter() {
        let (tab, made) = (tab.downgrade(), item.clone());
        entries.push(
            MenuItem::new(
                format!("new:{}", item.extension),
                item.type_name.to_string(),
            )
            .icon(icon(
                IconOf::Extension(item.extension.clone()),
                IconName::Appearance,
            ))
            .on_choose(move |window, cx| {
                tab.update(cx, |tab, cx| tab.new_file(&made, window, cx))
                    .ok();
            })
            .into(),
        );
    }
    if matches!(entries.last(), Some(MenuEntry::Separator)) {
        entries.pop();
    }
    entries
}
