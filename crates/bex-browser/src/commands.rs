//! The commands of the list, and the menus of the command bar.

use std::{ops::ControlFlow, rc::Rc};

use bex_core::{Entry, Location, dir::SortBy, entry::Kind, job::Cancel};
use bex_platform::{FileIntent, OpenAs, Owner};
use bex_settings::{FolderView, ViewMode};
use bex_ui::IconName;
use bex_workbench::{
    AppSettings, AppState, Availability, BarItem, BarMenu, Command, CommandBarLayout, CommandScope,
    Dialog, DialogAnswer, MenuEntry, MenuItem, MenuItemKind, OpenIn, SelectedItem, TabItem as _,
    Workbench, register_action, register_command, show_dialog,
};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, InteractiveElement, SharedString, Task,
    WeakEntity, Window, actions,
};

use crate::{
    context_menu::new_menu,
    extract::Into,
    shared::Shared,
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
        /// Ctrl+X.
        Cut,
        /// Ctrl+C.
        Copy,
        /// Ctrl+V: into the folder on the screen.
        Paste,
        /// Ctrl+Shift+C.
        CopyPath,
        /// The same, as other PCs find it.
        CopyNetworkPath,
        /// Delete: to the Recycle Bin.
        Delete,
        /// Shift+Delete.
        DeletePermanently,
        /// Ctrl+Shift+N.
        NewFolder,
        /// Ctrl+Z: takes the last file operation back.
        Undo,
        /// Ctrl+Y.
        Redo,
        /// Alt+Enter.
        Properties,
        /// Ctrl+Shift+Enter: starts the selected program with an administrator's rights.
        RunAsAdministrator,
        /// Unpacks beside the archive.
        ExtractHere,
        /// Unpacks into a folder with the name of the archive.
        ExtractAll,
        /// Unpacks where the person says.
        ExtractTo,
        /// Packs what is selected into a zip.
        Compress,
        /// Copies what is selected in S3 into the folder Downloads.
        Download,
        /// Copies it where the person says.
        DownloadTo,
        /// Copies files into the S3 place on the screen, after asking which.
        UploadFiles,
        /// Copies a folder there.
        UploadFolder,
        /// Windows' own context menu.
        MoreOptions,
        /// Ctrl+Shift+1: the folder as icons of 256 pixels.
        ShowExtraLargeIcons,
        /// Ctrl+Shift+2: of 96.
        ShowLargeIcons,
        /// Ctrl+Shift+3: of 48.
        ShowMediumIcons,
        /// Ctrl+Shift+6: one row for each item.
        ShowDetails,
        /// Shows or hides hidden items, everywhere.
        ToggleHidden,
        /// Shows or hides file name extensions, everywhere.
        ToggleExtensions,
    ]
);

type Tab = WeakEntity<FilesTab>;

/// More items than this are not opened without a question, as in Explorer.
const MANY: usize = 15;

pub(crate) fn tab_of(scope: &CommandScope) -> Option<gpui::Entity<FilesTab>> {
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
    let shows_it = |tab: &FilesTab| tab.listing.is_some() && tab.behind.is_none();
    if tab_of(scope).is_some_and(|tab| shows_it(tab.read(cx))) {
        Availability::Enabled
    } else {
        Availability::Disabled
    }
}

/// Something is selected, in a folder where things can be changed.
pub(crate) fn can_change(scope: &CommandScope, cx: &App) -> Availability {
    if tab_of(scope).is_some_and(|tab| tab.read(cx).changeable().is_some()) {
        has_selection(scope, cx)
    } else {
        Availability::Disabled
    }
}

/// The same, where files have a path.
fn can_change_on_disk(scope: &CommandScope, cx: &App) -> Availability {
    if in_s3(scope, cx) {
        Availability::Disabled
    } else {
        can_change(scope, cx)
    }
}

/// The tab shows a place in S3.
pub(crate) fn in_s3(scope: &CommandScope, cx: &App) -> bool {
    tab_of(scope).is_some_and(|tab| matches!(tab.read(cx).place(), Location::S3 { .. }))
}

/// The tab shows the inside of an archive.
pub(crate) fn in_archive(scope: &CommandScope, cx: &App) -> bool {
    tab_of(scope).is_some_and(|tab| matches!(tab.read(cx).place(), Location::Archive { .. }))
}

fn can_download(scope: &CommandScope, cx: &App) -> Availability {
    if in_s3(scope, cx) {
        has_selection(scope, cx)
    } else {
        Availability::Disabled
    }
}

fn can_upload(scope: &CommandScope, cx: &App) -> Availability {
    if in_s3(scope, cx) {
        can_add(scope, cx)
    } else {
        Availability::Disabled
    }
}

/// The folder on the screen can take new files.
fn can_add(scope: &CommandScope, cx: &App) -> Availability {
    tab_of(scope)
        .is_some_and(|tab| tab.read(cx).writable().is_some())
        .into()
}

/// The place is on a disk, so Windows knows it.
fn on_disk(scope: &CommandScope, cx: &App) -> Availability {
    let Some(tab) = tab_of(scope) else {
        return Availability::Disabled;
    };
    let tab = tab.read(cx);
    let on_page = tab.listing.is_none() && !scope.selection(cx).is_empty();
    (on_page || tab.place().local().is_some()).into()
}

fn can_paste(scope: &CommandScope, cx: &App) -> Availability {
    let can_paste = |tab: &FilesTab| tab.writable().is_some_and(|into| tab.can_paste(into, cx));
    tab_of(scope)
        .is_some_and(|tab| can_paste(tab.read(cx)))
        .into()
}

/// An archive is open, or only archives are selected, and there is a folder on a disk beside it.
fn can_extract(scope: &CommandScope, cx: &App) -> Availability {
    let Some(tab) = tab_of(scope) else {
        return Availability::Disabled;
    };
    let archives = tab.read(cx).archives(cx);
    let beside = |archive: &Location| matches!(archive.parent(), Some(Location::Local(_)));
    (!archives.is_empty() && archives.iter().all(beside)).into()
}

/// The name of the folder that "Extract to" makes.
pub(crate) fn extract_name(scope: &CommandScope, cx: &App) -> SharedString {
    let Some(tab) = tab_of(scope) else {
        return "Extract to a folder".into();
    };
    let tab = tab.read(cx);
    if matches!(tab.place(), Location::Archive { .. }) {
        return "Extract all".into();
    }
    match tab.archives(cx).as_slice() {
        [one] => {
            let name = one.file_name().unwrap_or_default();
            let folder = bex_archive::folder_name(&name.as_ref().display());
            format!("Extract to “{folder}\\”").into()
        }
        _ => "Extract each to its own folder".into(),
    }
}

/// "Undo move".
fn undo_name(redo: bool) -> impl Fn(&CommandScope, &App) -> SharedString {
    move |_, cx| {
        let engine = &Shared::of(cx).services.ops;
        let (word, next) = if redo {
            ("Redo", engine.next_redo())
        } else {
            ("Undo", engine.next_undo())
        };
        match next {
            Some(next) => format!("{word} {}", crate::words::verb(next.kind)).into(),
            None => word.into(),
        }
    }
}

fn file_commands() -> Vec<Command> {
    vec![
        Command::new("files.cut", "Cut", Cut)
            .icon(IconName::Cut)
            .enabled(|scope: &CommandScope, cx: &App| {
                if in_s3(scope, cx) {
                    return Availability::DisabledBecause("S3 items can't be cut.".into());
                }
                can_change(scope, cx)
            }),
        Command::new("files.copy", "Copy", Copy)
            .icon(IconName::Copy)
            .enabled(|scope: &CommandScope, cx: &App| {
                if on_disk(scope, cx).is_enabled() || in_s3(scope, cx) || in_archive(scope, cx) {
                    has_selection(scope, cx)
                } else {
                    Availability::Disabled
                }
            }),
        Command::new("files.paste", "Paste", Paste)
            .icon(IconName::Paste)
            .enabled(can_paste),
        Command::new("files.copy_path", "Copy as path", CopyPath)
            .icon(IconName::CopyTo)
            .enabled(on_disk),
        Command::new(
            "files.copy_network_path",
            "Copy network path",
            CopyNetworkPath,
        )
        .icon(IconName::CopyTo)
        .enabled(|scope: &CommandScope, cx: &App| {
            tab_of(scope).is_some_and(|tab| tab.read(cx).on_network_drive(cx))
        }),
        Command::new("files.delete", "Delete", Delete)
            .icon(IconName::Delete)
            .enabled(can_change),
        Command::new(
            "files.delete_permanently",
            "Delete permanently",
            DeletePermanently,
        )
        .enabled(can_change),
        Command::new("files.new_folder", "New folder", NewFolder)
            .icon(IconName::NewFolder)
            .enabled(can_add),
        Command::new("files.undo", "Undo", Undo)
            .icon(IconName::Undo)
            .name_when(undo_name(false))
            .enabled(|_: &CommandScope, cx: &App| {
                Shared::of(cx).services.ops.next_undo().is_some()
            }),
        Command::new("files.redo", "Redo", Redo)
            .name_when(undo_name(true))
            .enabled(|_: &CommandScope, cx: &App| {
                Shared::of(cx).services.ops.next_redo().is_some()
            }),
        Command::new("files.properties", "Properties", Properties)
            .icon(IconName::Info)
            .enabled(on_disk),
        Command::new(
            "files.run_as_administrator",
            "Run as administrator",
            RunAsAdministrator,
        )
        .icon(IconName::Shield)
        .enabled(can_change_on_disk),
        Command::new("files.extract_here", "Extract here", ExtractHere)
            .icon(IconName::Extract)
            .enabled(can_extract),
        Command::new("files.extract_all", "Extract to a folder", ExtractAll)
            .icon(IconName::Extract)
            .name_when(extract_name)
            .enabled(can_extract),
        Command::new("files.extract_to", "Extract to…", ExtractTo).enabled(
            |scope: &CommandScope, cx: &App| {
                tab_of(scope).is_some_and(|tab| !tab.read(cx).archives(cx).is_empty())
            },
        ),
        Command::new("files.compress", "Compress to ZIP file", Compress)
            .icon(IconName::Compress)
            .enabled(can_change_on_disk),
        Command::new("files.download", "Download", Download)
            .icon(IconName::Download)
            .enabled(can_download),
        Command::new("files.download_to", "Download to…", DownloadTo).enabled(can_download),
        Command::new("files.upload_files", "Upload files…", UploadFiles)
            .icon(IconName::Upload)
            .enabled(can_upload),
        Command::new("files.upload_folder", "Upload folder…", UploadFolder).enabled(can_upload),
        Command::new("files.more_options", "Show more options", MoreOptions)
            .icon(IconName::OpenNew)
            .enabled(on_disk),
    ]
}

pub(crate) fn register(cx: &mut App) {
    let is_files = |scope: &CommandScope, cx: &App| {
        // Quick Look shows what is selected in the current tab.
        if tab_of(scope).is_some_and(|tab| tab.read(cx).behind.is_none()) {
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
        Command::new(
            "view.extra_large_icons",
            "Extra large icons",
            ShowExtraLargeIcons,
        )
        .enabled(in_folder),
        Command::new("view.large_icons", "Large icons", ShowLargeIcons).enabled(in_folder),
        Command::new("view.medium_icons", "Medium icons", ShowMediumIcons).enabled(in_folder),
        Command::new("view.details", "Details", ShowDetails).enabled(in_folder),
        Command::new("view.hidden_items", "Hidden items", ToggleHidden)
            .toggled(|_, cx| Shared::of(cx).services.settings.get().show_hidden),
        Command::new("view.extensions", "File name extensions", ToggleExtensions)
            .toggled(|_, cx| Shared::of(cx).services.settings.get().show_extensions),
    ];
    hand_on::<Cut>("files.cut", cx);
    hand_on::<Copy>("files.copy", cx);
    hand_on::<Paste>("files.paste", cx);
    hand_on::<CopyPath>("files.copy_path", cx);
    hand_on::<Delete>("files.delete", cx);
    hand_on::<DeletePermanently>("files.delete_permanently", cx);
    hand_on::<NewFolder>("files.new_folder", cx);
    hand_on::<QuickLook>("files.quick_look", cx);
    for command in commands.into_iter().chain(file_commands()) {
        let command = or_the_one_before(command, cx);
        register_command(command, cx);
    }
}

/// Another tab can have files too: Storage shows them. There the command counts that was registered before this crate's,
/// because this one only knows its own lists.
pub(crate) fn hand_on<A: gpui::Action>(id: &'static str, cx: &mut App) {
    let Some(before) = Command::find(id, cx) else {
        return;
    };
    let action = before.action().boxed_clone();
    register_action::<A>(
        move |_, workbench, window, cx| {
            let tab = workbench.read(cx).active_tab().map(|tab| tab.view());
            if tab.is_some_and(|tab| tab.downcast::<FilesTab>().is_err()) {
                Workbench::run(&*action, window, cx);
            }
        },
        cx,
    );
}

pub(crate) fn or_the_one_before(command: Command, cx: &App) -> Command {
    let Some(before) = Command::find(command.id, cx) else {
        return command;
    };
    let own = command.clone();
    command.enabled(move |scope: &CommandScope, cx: &App| {
        if tab_of(scope).is_some() {
            own.availability(scope, cx)
        } else {
            before.availability(scope, cx)
        }
    })
}

impl FilesTab {
    /// Answers the commands of the list on its element.
    pub(crate) fn actions<E: InteractiveElement>(&self, element: E, cx: &Context<Self>) -> E {
        self.item_actions(element, cx)
            .on_action(cx.listener(Self::menu_key))
            .on_action(cx.listener(Self::move_in_list))
            .on_action(cx.listener(|tab, _: &SelectAll, _, cx| tab.select_all(cx)))
            .on_action(cx.listener(|tab, _: &InvertSelection, _, cx| tab.invert_selection(cx)))
            .on_action(cx.listener(|tab, _: &ToggleFocused, _, cx| tab.toggle_focused(cx)))
            .on_action(cx.listener(|tab, _: &StopLoading, window, cx| tab.cancel(window, cx)))
            .on_action(cx.listener(Self::quick_look))
            .on_action(cx.listener(|tab, _: &ShowExtraLargeIcons, _, cx| {
                tab.show_mode(ViewMode::ExtraLargeIcons, cx);
            }))
            .on_action(cx.listener(|tab, _: &ShowLargeIcons, _, cx| {
                tab.show_mode(ViewMode::LargeIcons, cx);
            }))
            .on_action(cx.listener(|tab, _: &ShowMediumIcons, _, cx| {
                tab.show_mode(ViewMode::MediumIcons, cx);
            }))
            .on_action(cx.listener(|tab, _: &ShowDetails, _, cx| {
                tab.show_mode(ViewMode::Details, cx);
            }))
    }

    /// The commands that are about what is selected, wherever its row is drawn.
    pub(crate) fn item_actions<E: InteractiveElement>(&self, element: E, cx: &Context<Self>) -> E {
        let element = crate::rename::actions(self.file_actions(element, cx), cx);
        element
            .on_action(cx.listener(|tab, _: &Open, window, cx| {
                if tab.toggle_focused_group(cx) {
                    return; // Enter on a header
                }
                tab.open_selected(OpenIn::Here, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &OpenInNewTab, window, cx| {
                tab.open_selected(OpenIn::Background, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &OpenInNewWindow, window, cx| {
                tab.open_selected(OpenIn::NewWindow, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &SelectNone, _, cx| tab.select_none(cx)))
            .on_action(cx.listener(|_, _: &ToggleHidden, _, cx| {
                AppSettings::update(cx, |settings| settings.show_hidden = !settings.show_hidden);
            }))
            .on_action(cx.listener(|_, _: &ToggleExtensions, _, cx| {
                AppSettings::update(cx, |settings| {
                    settings.show_extensions = !settings.show_extensions;
                });
            }))
    }

    fn file_actions<E: InteractiveElement>(&self, element: E, cx: &Context<Self>) -> E {
        element
            .on_action(cx.listener(|tab, _: &Cut, window, cx| {
                tab.copy_files(FileIntent::Cut, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &Copy, window, cx| {
                tab.copy_files(FileIntent::Copy, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &Paste, window, cx| {
                if let Some(folder) = tab.writable().cloned() {
                    tab.paste(folder, window, cx);
                }
            }))
            .on_action(cx.listener(|tab, _: &CopyPath, window, cx| tab.copy_paths(window, cx)))
            .on_action(cx.listener(|tab, _: &CopyNetworkPath, window, cx| {
                tab.copy_network_paths(window, cx);
            }))
            .on_action(cx.listener(|tab, _: &Delete, window, cx| tab.delete(false, window, cx)))
            .on_action(cx.listener(|tab, _: &DeletePermanently, window, cx| {
                tab.delete(true, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &NewFolder, window, cx| tab.new_folder(window, cx)))
            .on_action(cx.listener(|tab, _: &Undo, window, cx| tab.undo(false, window, cx)))
            .on_action(cx.listener(|tab, _: &Redo, window, cx| tab.undo(true, window, cx)))
            .on_action(cx.listener(|tab, _: &Properties, window, cx| tab.properties(window, cx)))
            .on_action(cx.listener(|tab, _: &RunAsAdministrator, window, cx| {
                for item in tab.selection(cx).items() {
                    if !item.entry.kind.is_container() {
                        tab.open_file(item.location, OpenAs::Administrator, window, cx);
                    }
                }
            }))
            .on_action(cx.listener(|tab, _: &ExtractHere, window, cx| {
                tab.extract(Into::Here, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &ExtractAll, window, cx| {
                tab.extract(Into::Folder, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &ExtractTo, window, cx| {
                tab.extract(Into::Chosen, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &Compress, window, cx| tab.compress(window, cx)))
            .on_action(cx.listener(|tab, _: &Download, window, cx| tab.download(window, cx)))
            .on_action(cx.listener(|tab, _: &DownloadTo, window, cx| tab.download_to(window, cx)))
            .on_action(cx.listener(|tab, _: &UploadFiles, window, cx| tab.upload(true, window, cx)))
            .on_action(cx.listener(|tab, _: &UploadFolder, window, cx| {
                tab.upload(false, window, cx);
            }))
            .on_action(cx.listener(|tab, _: &MoreOptions, window, cx| {
                tab.show_more_options(false, window, cx);
            }))
    }

    /// Esc: the first of these that applies (ux-spec.md, section 2).
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_marquee(cx)
            || self.end_search(cx)
            || self.stop_loading(cx)
            || self.cancel_cut(window, cx)
        {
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
            Some(crate::home::Thing::Pinned(pin)) if self.listing.is_none() && pin.unavailable => {
                if let Some(workbench) = Workbench::of(window, cx) {
                    // The answer can come back to this tab.
                    window.defer(cx, move |window, cx| {
                        crate::pins::open(pin.location, open_in, &workbench, window, cx);
                    });
                }
                return;
            }
            Some(thing) if self.listing.is_none() => vec![thing.item()],
            _ => self.selection(cx).items(),
        };
        if items.len() > MANY {
            let tab = cx.weak_entity();
            let title = format!("Open {}?", crate::words::items(items.len() as u64));
            let dialog = Dialog::new("open_many", title, "Open")
                .message("Each file opens in its app, and each folder in a tab.")
                .for_tab(cx.entity_id())
                .on_answer(move |answer, window, cx| {
                    if answer == DialogAnswer::Primary {
                        tab.update(cx, |tab, cx| tab.open_items(items, open_in, window, cx))
                            .ok();
                    }
                });
            show_dialog(dialog, window, cx);
            return;
        }
        self.open_items(items, open_in, window, cx);
    }

    /// Opens one item in this tab, as Enter in the list does. For what the preview lists.
    pub fn open_item(&mut self, item: SelectedItem, window: &mut Window, cx: &mut Context<Self>) {
        self.open_items(vec![item], OpenIn::Here, window, cx);
    }

    fn open_items(
        &mut self,
        items: Vec<SelectedItem>,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.behind.is_some()
            && open_in == OpenIn::Here
            && let Some(tab) = self.in_front(cx)
        {
            // It has the way back, and the line that says how far a copy out of an archive or S3 is.
            window.defer(cx, move |window, cx| {
                tab.update(cx, |tab, cx| tab.open_items(items, open_in, window, cx));
            });
            return;
        }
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
            return match file {
                Location::S3 { .. } => {
                    if let Some(folder) = file.parent() {
                        crate::recents::worked_in(&folder, cx);
                    }
                    self.open_from_elsewhere(file, how, window, cx);
                }
                _ => self.open_from_archive(file, how, window, cx),
            };
        };
        let services = Shared::of(cx).services.clone();
        AppState::update(cx, |state| {
            state.file_opened(&file, bex_core::entry::Time::now());
        });
        let owner = owner_of(window);
        let sort = self.order_around(&file);
        let shell = services.platform.shell.clone();
        let (reply, opened) = futures::channel::oneshot::channel();
        let is_shortcut = how == OpenAs::Default
            && path
                .file_name()
                .is_some_and(|name| name.extension().eq_ignore_ascii_case(b"lnk"));
        let backends = services.backends.clone();
        let open = {
            let (shell, path) = (shell.clone(), path.clone());
            move |reply: bex_platform::Reply<()>| match sort {
                Some(sort) => shell.open_in_list(owner, path, how, sort, reply),
                None => shell.open(owner, path, how, reply),
            }
        };
        let target = is_shortcut.then(|| {
            let (reply, target) = futures::channel::oneshot::channel();
            shell.shortcut_target(
                path.clone(),
                Box::new(move |target| _ = reply.send(target.ok())),
            );
            target
        });
        let handle = window.window_handle();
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
            let opened = opened.await;
            if matches!(opened, Ok(Ok(())))
                && let Some(folder) = file.parent()
            {
                cx.update(|cx| crate::recents::worked_in(&folder, cx));
            }
            if let Ok(Err(error)) = opened
                && !error.is_cancelled()
            {
                log::warn!("cannot open {}: {error}", path.display());
                handle
                    .update(cx, |_, window, cx| {
                        this.update(cx, |tab, cx| {
                            tab.could_not_open(&Location::Local(path), &error, window, cx);
                        })
                        .ok();
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// The order of the list a file is in, if that is the list of its folder: a viewer's arrows then go the same way.
    /// Results of a search are from many folders, and a copy out of an archive or S3 is alone in its own.
    fn order_around(&self, file: &Location) -> Option<bex_core::dir::Sort> {
        let listing = self.listing.as_ref()?;
        let shown =
            self.results.is_none() && file.parent().is_some_and(|f| f == *listing.location());
        shown.then(|| listing.snapshot.view().sort)
    }

    pub(crate) fn could_not_open(
        &mut self,
        at: &Location,
        error: &bex_core::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.could_not("open", at, error, window, cx);
    }

    /// Says why a file can't be opened, or dragged, which begins with opening it.
    pub(crate) fn could_not(
        &mut self,
        act: &str,
        at: &Location,
        error: &bex_core::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use bex_core::error::{ErrorKind, Reason};
        let name = at.title();
        let text = match error.kind() {
            ErrorKind::NotFound => format!("“{name}” was moved or deleted."),
            _ if error.reason() == Some(Reason::BeingDeleted) => {
                format!("“{name}” is being deleted and can't be used any more.")
            }
            ErrorKind::AccessDenied => format!("You don't have permission to open “{name}”."),
            ErrorKind::Auth => {
                format!("“{name}” is in a protected archive. Extract the archive to {act} it.")
            }
            _ => match crate::words::system(error) {
                Some(text) => format!("Windows says: {text}"),
                None => "Windows doesn't say why.".into(),
            },
        };
        let dialog = Dialog::new("open", format!("Can't {act} “{name}”"), "Close")
            .message(text)
            .without_cancel()
            .for_tab(cx.entity_id());
        show_dialog(dialog, window, cx);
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

/// The command bar of a folder. `extract`: there is an archive to extract.
pub(crate) fn bar(extract: bool, in_s3: bool) -> CommandBarLayout {
    let menu = |id: &'static str, name: &'static str, icon: IconName, entries| {
        BarItem::Menu(BarMenu {
            automation_id: id.into(),
            name: name.into(),
            icon: icon.into(),
            enabled: true,
            entries,
        })
    };
    let mut layout = CommandBarLayout {
        items: vec![
            menu("commands.new", "New", IconName::Add, Rc::new(new_menu)),
            BarItem::Divider,
            BarItem::icon("files.cut"),
            BarItem::icon("files.copy"),
            BarItem::icon("files.paste"),
            BarItem::icon("files.rename"),
            BarItem::icon("files.delete"),
            BarItem::Divider,
            menu("commands.sort", "Sort", IconName::Sort, Rc::new(sort_menu)),
            menu("commands.view", "View", IconName::View, Rc::new(view_menu)),
        ],
        more: Some(Rc::new(more_menu)),
        end: vec![BarItem::labelled("preview.toggle")],
    };
    if in_s3 {
        layout.items.extend([
            BarItem::Divider,
            BarItem::labelled("files.upload_files"),
            BarItem::labelled("files.download"),
        ]);
    }
    if extract {
        let entries = |scope: &CommandScope, cx: &App| {
            let ids = [
                "files.extract_all",
                "files.extract_here",
                "files.extract_to",
            ];
            command_entries(&ids, scope, cx)
        };
        layout.items.extend([
            BarItem::Divider,
            menu(
                "commands.extract",
                "Extract",
                IconName::Extract,
                Rc::new(entries),
            ),
        ]);
    }
    layout
}

/// "Copy network path", where it applies: most people have no network drive.
fn network_path_entry(scope: &CommandScope, cx: &App) -> Option<MenuEntry> {
    let tab = tab_of(scope).filter(|tab| tab.read(cx).on_network_drive(cx))?;
    let tab = tab.downgrade();
    // Not by the command, which does nothing once the drive has gone. The person is to hear why.
    let item = MenuItem::command("files.copy_network_path", scope, cx)?;
    let item = item.on_choose(move |window, cx| {
        tab.update(cx, |tab, cx| tab.copy_network_paths(window, cx))
            .ok();
    });
    Some(item.into())
}

/// Registered commands as entries, without those nobody has registered.
pub(crate) fn command_entries(ids: &[&str], scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let mut separate = false;
    for id in ids {
        if *id == "-" {
            separate = !entries.is_empty();
        } else if *id == "files.copy_network_path" {
            entries.extend(network_path_entry(scope, cx));
        } else if let Some(item) = MenuItem::command(id, scope, cx) {
            if std::mem::take(&mut separate) {
                entries.push(MenuEntry::Separator);
            }
            entries.push(item.into());
        }
    }
    entries
}

/// The tab whose order the menus change. The preview has one order: the button is above the current tab, and sorts that.
fn ordered_tab(scope: &CommandScope, cx: &App) -> Option<Entity<FilesTab>> {
    let tab = tab_of(scope)?;
    Some(match tab.read(cx).behind {
        Some(_) => tab.read(cx).in_front(cx).unwrap_or(tab),
        None => tab,
    })
}

/// "Sort" in the command bar.
pub(crate) fn sort_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let mut entries = sort_choices(scope, cx);
    entries.extend([MenuEntry::Separator, group_by(scope, cx)]);
    entries
}

/// "Group by", with its choices.
pub(crate) fn group_by(scope: &CommandScope, cx: &App) -> MenuEntry {
    let choices = ordered_tab(scope, cx).map(|tab| group_choices(&tab, cx));
    MenuItem::new("group", "Group by")
        .icon(IconName::Group)
        .kind(MenuItemKind::Submenu(choices.unwrap_or_default()))
        .into()
}

fn group_choices(tab: &Entity<FilesTab>, cx: &App) -> Vec<MenuEntry> {
    let (view, can) = {
        let tab = tab.read(cx);
        (tab.view(), tab.listing.is_some())
    };
    let choice = |id: &'static str, name: &'static str, now: &FolderView, can: bool| -> MenuEntry {
        let (tab, chosen) = (tab.downgrade(), (now.group, now.group_reversed));
        MenuItem::new(id, name)
            .kind(MenuItemKind::Radio(
                (view.group, view.group_reversed) == chosen,
            ))
            .disabled(!can)
            .on_choose(move |_, cx| {
                tab.update(cx, |tab, cx| {
                    let mut view = tab.view();
                    (view.group, view.group_reversed) = chosen;
                    tab.set_view(view, cx);
                })
                .ok();
            })
            .into()
    };
    let by = |id: &'static str, name: &'static str, by: Option<SortBy>| {
        // The one that is chosen keeps its direction.
        let now = FolderView {
            group: by,
            group_reversed: view.group == by && view.group_reversed,
            ..FolderView::default()
        };
        choice(id, name, &now, can)
    };
    let to = |id: &'static str, name: &'static str, descending: bool| {
        let mut now = view.clone();
        now.group_reversed ^= now.group_descending() != descending;
        choice(id, name, &now, can && view.group.is_some())
    };
    vec![
        by("group.none", "None", None),
        by("group.name", "Name", Some(SortBy::Name)),
        by(
            "group.datemodified",
            "Date modified",
            Some(SortBy::Modified),
        ),
        by("group.type", "Type", Some(SortBy::Type)),
        by("group.size", "Size", Some(SortBy::Size)),
        MenuEntry::Separator,
        to("group.ascending", "Ascending", false),
        to("group.descending", "Descending", true),
    ]
}

/// "Sort by", for the menu of the empty space.
pub(crate) fn sort_choices(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let Some(tab) = ordered_tab(scope, cx) else {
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

/// "View" in the command bar.
pub(crate) fn view_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    view_choices(scope, Some(group_by(scope, cx)), cx)
}

/// The same with this below the views. The menu of the empty space has "Group by" itself.
pub(crate) fn view_choices(
    scope: &CommandScope,
    group: Option<MenuEntry>,
    cx: &App,
) -> Vec<MenuEntry> {
    let view = tab_of(scope).map(|tab| tab.read(cx).view());
    let views = [
        ("view.extra_large_icons", ViewMode::ExtraLargeIcons),
        ("view.large_icons", ViewMode::LargeIcons),
        ("view.medium_icons", ViewMode::MediumIcons),
        ("view.details", ViewMode::Details),
    ];
    let mut entries: Vec<MenuEntry> = Vec::new();
    for (id, mode) in views {
        // The wheel stops between them too. Then the next smaller one is marked.
        let on = view.as_ref().is_some_and(|view| view.menu_mode() == mode);
        let item = MenuItem::command(id, scope, cx);
        entries.extend(item.map(|item| item.kind(MenuItemKind::Radio(on)).into()));
    }
    entries.push(MenuEntry::Separator);
    if let Some(group) = group {
        entries.extend([group, MenuEntry::Separator]);
    }
    entries.extend(command_entries(
        &[
            "view.extensions",
            "view.hidden_items",
            "-",
            "preview.toggle",
        ],
        scope,
        cx,
    ));
    entries
}

pub(crate) fn more_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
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
            "terminal.open_here",
            "storage.show",
            "explorer.open",
            "-",
            "files.properties",
            "-",
            "tabs.side",
            "settings.open",
        ],
        scope,
        cx,
    )
}
