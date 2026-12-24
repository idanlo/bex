//! The commands of the list, and the menus of the command bar.

use std::{ops::ControlFlow, rc::Rc};

use bex_core::{Entry, Location, dir::SortBy, entry::Kind, job::Cancel};
use bex_platform::{OpenAs, Owner};
use bex_ui::IconName;
use bex_workbench::{
    Availability, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, MenuEntry, MenuItem,
    MenuItemKind, OpenIn, TabItem as _, register_command,
};
use gpui::{
    App, AppContext as _, AsyncApp, Context, InteractiveElement, SharedString, Task, WeakEntity,
    Window, actions,
};

use crate::{
    shared::{Shared, settings_changed},
    tab::{FilesTab, is_archive_file},
};

actions!(
    files,
    [
        /// Enter: opens what is selected.
        Open,
        /// Ctrl+Enter: opens the selected folders in new tabs, in the background.
        OpenInNewTab,
        /// Shift+Enter: opens the selected folders in a new window.
        OpenInNewWindow,
        /// Selects everything.
        SelectAll,
        /// Selects nothing.
        SelectNone,
        /// Selects what isn't, and the other way round.
        InvertSelection,
        /// Ctrl+Space: selects or deselects the focused item.
        ToggleFocused,
        /// Esc in the list.
        StopLoading,
        /// Space in the list.
        QuickLook,
        /// Shows or hides hidden items, everywhere.
        ToggleHidden,
        /// Shows or hides file name extensions, everywhere.
        ToggleExtensions,
    ]
);

type Tab = WeakEntity<FilesTab>;

fn tab_of(scope: &CommandScope) -> Option<gpui::Entity<FilesTab>> {
    scope.tab_as::<FilesTab>()
}

/// Something is selected.
pub(crate) fn has_selection(scope: &CommandScope, cx: &App) -> Availability {
    if scope.selection(cx).is_empty() {
        Availability::DisabledBecause("Nothing is selected.".into())
    } else {
        Availability::Enabled
    }
}

/// The tab shows a folder, not Home.
fn in_folder(scope: &CommandScope, cx: &App) -> Availability {
    if tab_of(scope).is_some_and(|tab| tab.read(cx).listing.is_some()) {
        Availability::Enabled
    } else {
        Availability::Disabled
    }
}

pub(crate) fn register(cx: &mut App) {
    let is_files = |scope: &CommandScope, _: &App| {
        if tab_of(scope).is_some() {
            Availability::Enabled
        } else {
            Availability::Disabled
        }
    };
    let commands = [
        Command::new("files.open", "Open", Open).enabled(has_selection),
        Command::new("files.open_in_new_tab", "Open in new tab", OpenInNewTab)
            .icon(IconName::OpenNew)
            .enabled(has_selection),
        Command::new(
            "files.open_in_new_window",
            "Open in new window",
            OpenInNewWindow,
        )
        .icon(IconName::NewWindow)
        .enabled(has_selection),
        Command::new("files.select_all", "Select all", SelectAll)
            .icon(IconName::SelectAll)
            .enabled(in_folder),
        Command::new("files.select_none", "Select none", SelectNone).enabled(has_selection),
        Command::new(
            "files.invert_selection",
            "Invert selection",
            InvertSelection,
        )
        .enabled(in_folder),
        Command::new(
            "list.toggle",
            "Select or deselect the focused item",
            ToggleFocused,
        )
        .internal(),
        Command::new("list.cancel", "Stop loading", StopLoading).internal(),
        // Always possible in the list: Space also selects, and is a letter of a name.
        Command::new("files.quick_look", "Quick Look", QuickLook)
            .icon(IconName::QuickLook)
            .enabled(is_files),
        Command::new("view.hidden_items", "Hidden items", ToggleHidden)
            .toggled(|_, cx| Shared::of(cx).services.settings.get().show_hidden),
        Command::new("view.extensions", "File name extensions", ToggleExtensions)
            .toggled(|_, cx| Shared::of(cx).services.settings.get().show_extensions),
    ];
    for command in commands {
        register_command(command, cx);
    }
}

impl FilesTab {
    /// Answers the commands of the list on its element.
    pub(crate) fn actions<E: InteractiveElement>(&self, element: E, cx: &Context<Self>) -> E {
        element
            .on_action(cx.listener(Self::move_in_list))
            .on_action(cx.listener(|tab, _: &Open, window, cx| {
                tab.open_selected(OpenIn::Here, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &OpenInNewTab, window, cx| {
                tab.open_selected(OpenIn::Background, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &OpenInNewWindow, window, cx| {
                tab.open_selected(OpenIn::NewWindow, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &SelectAll, _, cx| tab.select_all(cx)))
            .on_action(cx.listener(|tab, _: &SelectNone, _, cx| tab.select_none(cx)))
            .on_action(cx.listener(|tab, _: &InvertSelection, _, cx| tab.invert_selection(cx)))
            .on_action(cx.listener(|tab, _: &ToggleFocused, _, cx| tab.toggle_focused(cx)))
            .on_action(cx.listener(|tab, _: &StopLoading, window, cx| tab.cancel(window, cx)))
            .on_action(cx.listener(Self::quick_look))
            .on_action(cx.listener(|_, _: &ToggleHidden, _, cx| {
                let settings = &Shared::of(cx).services.settings;
                settings.update(|settings| settings.show_hidden = !settings.show_hidden);
                cx.defer(settings_changed);
            }))
            .on_action(cx.listener(|_, _: &ToggleExtensions, _, cx| {
                let settings = &Shared::of(cx).services.settings;
                settings.update(|settings| settings.show_extensions = !settings.show_extensions);
                cx.defer(settings_changed);
            }))
    }

    /// Esc: the first of these that applies (ux-spec.md, section 2).
    fn cancel(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_marquee(cx) || self.stop_loading(cx) {
            return;
        }
        self.typed.forget();
        cx.notify();
    }

    fn quick_look(&mut self, _: &QuickLook, window: &mut Window, cx: &mut Context<Self>) {
        if self.space(cx) {
            return;
        }
        let (Some(show), Some(workbench)) =
            (Shared::of(cx).quick_look.clone(), self.workbench.upgrade())
        else {
            return;
        };
        // It looks at the selection of this tab.
        window.defer(cx, move |window, cx| show(&workbench, window, cx));
    }

    /// Opens what is selected: a folder here, several folders in tabs, files in their programs.
    pub(crate) fn open_selected(
        &mut self,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = match self.selected_thing(cx) {
            Some(thing) if self.listing.is_none() => vec![thing.item()],
            _ => self.selection(cx).items(),
        };
        let mut folders = Vec::new();
        let mut files = Vec::new();
        for item in items {
            if item.entry.kind.is_container() {
                folders.push(item.location);
            } else if is_archive_file(&item.entry.name, item.entry.kind) {
                folders.push(item.location.enter_archive());
            } else {
                files.push(item.location);
            }
        }
        if open_in == OpenIn::Here {
            for file in files {
                self.open_file(file, OpenAs::Default, window, cx);
            }
        }
        let open_in = match (open_in, folders.len()) {
            (OpenIn::Here, 1) => OpenIn::Here,
            (OpenIn::Here, _) => OpenIn::Background,
            (other, _) => other,
        };
        for folder in folders {
            self.open_place(folder, open_in, window, cx);
        }
    }

    /// Opens a file with a program. A shortcut to a folder goes there.
    pub(crate) fn open_file(
        &mut self,
        file: Location,
        how: OpenAs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = file.local().cloned() else {
            return; // a file in an archive has to be extracted before a program can have it
        };
        let services = Shared::of(cx).services.clone();
        services.state.update(|state| {
            state.file_opened(&file, bex_core::entry::Time::now());
        });
        let owner = owner_of(window);
        let shell = services.platform.shell.clone();
        let (reply, opened) = futures::channel::oneshot::channel();
        let is_shortcut = how == OpenAs::Default
            && path
                .file_name()
                .is_some_and(|name| name.extension().eq_ignore_ascii_case(b"lnk"));
        let backends = services.backends.clone();
        let open = {
            let (shell, path) = (shell.clone(), path.clone());
            move |reply: bex_platform::Reply<()>| shell.open(owner, path, how, reply)
        };
        let target = is_shortcut.then(|| {
            let (reply, target) = futures::channel::oneshot::channel();
            shell.shortcut_target(
                path.clone(),
                Box::new(move |target| _ = reply.send(target.ok())),
            );
            target
        });
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            if let Some(target) = target
                && let Ok(Some(target)) = target.await
            {
                let folder = Location::Local(target);
                let at = folder.clone();
                let kind = cx.background_spawn(async move {
                    let entry = backends.for_location(&at).and_then(|b| b.stat(&at));
                    entry.map(|entry| entry.kind)
                });
                if kind.await.is_ok_and(Kind::is_container) {
                    this.update(cx, |tab, cx| tab.go(folder, None, cx)).ok();
                    return;
                }
            }
            open(Box::new(move |result| _ = reply.send(result)));
            if let Ok(Err(error)) = opened.await
                && !error.is_cancelled()
            {
                log::warn!("cannot open {}: {error}", path.display());
                this.update(cx, |tab, cx| tab.could_not_open(&path, &error, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn could_not_open(
        &mut self,
        path: &bex_core::path::LocalPath,
        error: &bex_core::Error,
        cx: &mut Context<Self>,
    ) {
        _ = (path, error, cx);
    }
}

/// The window for dialogs of Windows.
pub(crate) fn owner_of(window: &Window) -> Owner {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Owner(handle.hwnd.get()),
        _ => Owner::NONE,
    }
}

/// A folder inside another one.
#[derive(Clone)]
pub(crate) struct Subfolder {
    pub name: SharedString,
    pub location: Location,
}

/// The folders inside a place, by name, read on a worker. Empty if it can't be read. Hidden ones are left out unless
/// the person wants to see them.
pub(crate) fn subfolders(place: Location, cx: &App) -> Task<Vec<Subfolder>> {
    let shared = Shared::of(cx);
    if matches!(place, Location::ThisPc) {
        let drives = shared
            .places
            .read(cx)
            .drives()
            .iter()
            .map(|drive| Subfolder {
                name: drive.name.clone(),
                location: drive.location.clone(),
            });
        return Task::ready(drives.collect());
    }
    let settings = shared.services.settings.get();
    let options = bex_core::dir::ViewOptions {
        show_hidden: settings.show_hidden,
        show_protected: settings.show_protected,
        ..Default::default()
    };
    let backends = shared.services.backends.clone();
    let keyer = shared.services.platform.sort_keyer.clone();
    cx.background_spawn(async move {
        let mut found: Vec<Entry> = Vec::new();
        let listed = backends.for_location(&place).and_then(|backend| {
            backend.list(&place, &Cancel::new(), &mut |entries| {
                found.extend(entries.into_iter().filter(|entry| {
                    use bex_core::entry::Attrs;
                    let hidden = entry.attrs.contains(Attrs::HIDDEN);
                    let protected = hidden && entry.attrs.contains(Attrs::SYSTEM);
                    entry.kind.is_container()
                        && (!hidden || options.show_hidden)
                        && (!protected || options.show_protected)
                }));
                ControlFlow::Continue(())
            })
        });
        if let Err(error) = listed {
            log::debug!("no folders of {place}: {error}");
        }
        found.sort_by_cached_key(|entry| {
            let mut key = Vec::new();
            keyer.push_key(entry.name.as_ref(), &mut key);
            key
        });
        found
            .into_iter()
            .filter_map(|entry| {
                Some(Subfolder {
                    location: place.child(&entry.name, entry.kind)?,
                    name: entry.name.display().into_owned().into(),
                })
            })
            .collect()
    })
}

/// The menu of a breadcrumb: the folders inside, with the one on the path checked.
pub(crate) fn folders_menu(
    place: Location,
    next: Option<Location>,
    cx: &mut Context<FilesTab>,
) -> Task<Vec<MenuEntry>> {
    let folders = subfolders(place, cx);
    cx.spawn(async move |tab, _| {
        let entry = |(index, folder): (usize, Subfolder)| {
            let (tab, location) = (tab.clone(), folder.location.clone());
            let on_path = next
                .as_ref()
                .is_some_and(|next| next.is_same(&folder.location));
            let item =
                MenuItem::new(format!("folder:{index}"), folder.name).on_choose(move |_, cx| {
                    let location = location.clone();
                    tab.update(cx, |tab, cx| tab.go(location, None, cx)).ok();
                });
            if on_path {
                item.kind(MenuItemKind::Radio(true)).into()
            } else {
                item.icon(IconName::Folder).into()
            }
        };
        folders.await.into_iter().enumerate().map(entry).collect()
    })
}

/// The command bar of a folder.
pub(crate) fn bar() -> CommandBarLayout {
    let menu = |id: &'static str, name: &'static str, icon: IconName, entries| {
        BarItem::Menu(BarMenu {
            automation_id: id.into(),
            name: name.into(),
            icon: icon.into(),
            enabled: true,
            entries,
        })
    };
    CommandBarLayout {
        items: vec![
            menu("commands.new", "New", IconName::Add, Rc::new(new_menu)),
            BarItem::Divider,
            BarItem::icon("files.cut"),
            BarItem::icon("files.copy"),
            BarItem::icon("files.paste"),
            BarItem::icon("files.rename"),
            BarItem::icon("files.share"),
            BarItem::icon("files.delete"),
            BarItem::Divider,
            menu("commands.sort", "Sort", IconName::Sort, Rc::new(sort_menu)),
            menu("commands.view", "View", IconName::View, Rc::new(view_menu)),
        ],
        more: Some(Rc::new(more_menu)),
        end: vec![BarItem::labelled("preview.toggle")],
    }
}

/// Registered commands as entries, without those nobody has registered.
pub(crate) fn command_entries(ids: &[&str], scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let mut separate = false;
    for id in ids {
        if *id == "-" {
            separate = !entries.is_empty();
        } else if let Some(item) = MenuItem::command(id, scope, cx) {
            if std::mem::take(&mut separate) {
                entries.push(MenuEntry::Separator);
            }
            entries.push(item.into());
        }
    }
    entries
}

fn new_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    command_entries(&["files.new_folder"], scope, cx)
}

pub(crate) fn sort_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let Some(tab) = tab_of(scope) else {
        return Vec::new();
    };
    let (sort, can) = {
        let tab = tab.read(cx);
        (tab.view().sort, tab.listing.is_some())
    };
    let tab: Tab = tab.downgrade();
    let choice = |id: &'static str, name: &'static str, on: bool, choose: Box<Choose>| {
        let tab = tab.clone();
        MenuItem::new(id, name)
            .kind(MenuItemKind::Radio(on))
            .disabled(!can)
            .on_choose(move |_, cx| {
                tab.update(cx, |tab, cx| choose(tab, cx)).ok();
            })
            .into()
    };
    let by = |by: SortBy| -> Box<Choose> {
        Box::new(move |tab, cx| {
            if tab.view().sort.by != by {
                tab.sort_by(by, cx);
            }
        })
    };
    let descending = |descending: bool| -> Box<Choose> {
        Box::new(move |tab, cx| {
            let mut view = tab.view();
            view.sort.descending = descending;
            tab.set_view(view, cx);
        })
    };
    let is = |by: SortBy| sort.by == by;
    vec![
        choice("name", "Name", is(SortBy::Name), by(SortBy::Name)),
        choice(
            "datemodified",
            "Date modified",
            is(SortBy::Modified),
            by(SortBy::Modified),
        ),
        choice("type", "Type", is(SortBy::Type), by(SortBy::Type)),
        choice("size", "Size", is(SortBy::Size), by(SortBy::Size)),
        MenuEntry::Separator,
        choice(
            "ascending",
            "Ascending",
            !sort.descending,
            descending(false),
        ),
        choice(
            "descending",
            "Descending",
            sort.descending,
            descending(true),
        ),
    ]
}

type Choose = dyn Fn(&mut FilesTab, &mut Context<FilesTab>);

pub(crate) fn view_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    command_entries(
        &[
            "view.extra_large_icons",
            "view.large_icons",
            "view.medium_icons",
            "view.list",
            "view.details",
            "view.tiles",
            "-",
            "view.extensions",
            "view.hidden_items",
            "-",
            "preview.toggle",
        ],
        scope,
        cx,
    )
}

fn more_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    command_entries(
        &[
            "files.undo",
            "files.redo",
            "-",
            "files.select_all",
            "files.select_none",
            "files.invert_selection",
            "-",
            "files.copy_path",
            "-",
            "files.properties",
            "-",
            "tabs.side",
        ],
        scope,
        cx,
    )
}
