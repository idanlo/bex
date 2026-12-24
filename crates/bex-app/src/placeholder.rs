//! Something to put in the window until the Files tab exists.
//!
//! Most places here are made up and nothing reads a disk. Other folders are taken as they come from the address bar.
//! This file shows what a feature crate does with `bex-workbench`, and it goes away when `bex-files` registers the real
//! `files` tab, its commands and its sections.

use std::{cell::RefCell, rc::Rc};

use bex_core::{Entry, Kind, Location};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, IconName, TypeExt as _,
    focus_ring_shadows, metrics,
};
use bex_workbench::{
    Address, Availability, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, Crumb,
    Dialog, DialogAnswer, History, HistoryEntry, MenuEntry, MenuItem, MenuItemKind, MenuOptions,
    NavNode, NavSection, NavigateTo, Navigation, NewTabEntry, OpenIn, OverlayOptions, Placement,
    SearchScope, SearchState, SelectedItem, StatusText, TabEvent, TabItem, TabKind, TabRequest,
    TabSelection, Workbench,
    actions::{MoveInList, ShowContextMenu},
    context, nav_key, register_command, register_nav_section, register_tab_kind, set_default_tab,
    show_dialog, show_menu, show_overlay,
};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Render,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window,
    actions, div, prelude::FluentBuilder as _, px,
};
use serde_json::{Value, json};

const KIND: &str = "files";
const FILE: &str = "example.pdf";
const FILE_SIZE: u64 = 3_785_359;

actions!(
    placeholder,
    [
        Cut, Copy, Paste, Rename, Share, Delete, NewFolder, SelectAll, QuickLook
    ]
);

/// A made-up folder.
struct Place {
    path: &'static str,
    name: &'static str,
    icon: IconName,
    /// Index of the place that contains it.
    parent: Option<usize>,
    items: usize,
}

const fn place(
    path: &'static str,
    name: &'static str,
    icon: IconName,
    parent: Option<usize>,
    items: usize,
) -> Place {
    Place {
        path,
        name,
        icon,
        parent,
        items,
    }
}

const MADE_UP: &[Place] = &[
    place("home", "Home", IconName::Home, None, 0),
    place("thispc", "This PC", IconName::Pc, None, 2),
    place(r"C:\", "Local Disk (C:)", IconName::Storage, Some(1), 6),
    place(r"C:\Users", "Users", IconName::Folder, Some(2), 2),
    place(r"C:\Users\sam", "sam", IconName::Folder, Some(3), 9),
    place(
        r"C:\Users\sam\Desktop",
        "Desktop",
        IconName::Folder,
        Some(4),
        4,
    ),
    place(
        r"C:\Users\sam\Downloads",
        "Downloads",
        IconName::Download,
        Some(4),
        26,
    ),
    place(
        r"C:\Users\sam\Documents",
        "Documents",
        IconName::Folder,
        Some(4),
        112,
    ),
    place(r"D:\", "Data (D:)", IconName::Storage, Some(1), 12),
];

thread_local! {
    /// The made-up places, and the real ones that were opened since. They are never forgotten: this file goes away.
    static KNOWN: RefCell<Vec<&'static Place>> = RefCell::new(MADE_UP.iter().collect());
}

fn known() -> Vec<&'static Place> {
    KNOWN.with_borrow(Clone::clone)
}

fn at(index: usize) -> &'static Place {
    KNOWN.with_borrow(|known| known[index])
}

impl Place {
    fn location(&self) -> Option<Location> {
        match self.path {
            "home" => Some(Location::Home),
            "thispc" => Some(Location::ThisPc),
            path => Location::parse(path).ok(),
        }
    }

    /// What the address says.
    fn address(&self) -> &'static str {
        match self.path {
            "home" | "thispc" => self.name,
            path => path,
        }
    }

    /// How the navigation pane calls it.
    fn key(&self) -> SharedString {
        match self.location() {
            Some(location) => nav_key(&location),
            None => self.path.into(),
        }
    }

    fn request(&self) -> TabRequest {
        match self.location() {
            Some(location) => TabRequest::new(KIND).location(location),
            None => TabRequest::with_state(KIND, json!({ "path": self.path })),
        }
    }
}

fn find(path: &str) -> Option<usize> {
    known().iter().position(|place| place.path == path)
}

fn find_location(location: &Location) -> Option<usize> {
    let found = known().iter().position(|place| {
        place
            .location()
            .is_some_and(|place| place.is_same(location))
    });
    if found.is_some() {
        return found;
    }
    location.local()?;
    let parent = location.parent().and_then(|parent| find_location(&parent));
    let place = Place {
        path: location.to_string().leak(),
        name: location.title().leak(),
        icon: IconName::Folder,
        parent,
        items: 0,
    };
    KNOWN.with_borrow_mut(|known| known.push(Box::leak(Box::new(place))));
    Some(known().len() - 1)
}

/// Which place a tab should show. Home when the request does not say.
fn place_of(request: &TabRequest) -> Option<usize> {
    match (&request.location, &request.state) {
        (Some(location), _) => find_location(location),
        (None, Some(state)) => find(state.get("path")?.as_str()?),
        (None, None) => Some(0),
    }
}

/// Registers the placeholder.
pub fn init(cx: &mut App) {
    register_tab_kind(
        TabKind::new(KIND, 0, |request, workbench, _, cx| {
            let place =
                place_of(request).ok_or_else(|| anyhow::anyhow!("no such place: {request:?}"))?;
            Ok(cx.new(|cx| PlaceholderTab::new(place, workbench, cx)))
        })
        .serves(|location| {
            location.local().is_some() || matches!(location, Location::Home | Location::ThisPc)
        })
        .entries(|_| {
            vec![NewTabEntry {
                id: "newfoldertab".into(),
                name: "New folder tab".into(),
                icon: IconName::Folder.into(),
                request: TabRequest::new(KIND),
            }]
        }),
        cx,
    );
    set_default_tab(TabRequest::new(KIND), cx);

    let selected = |scope: &CommandScope, cx: &App| match scope.selection(cx).count {
        0 => Availability::DisabledBecause("Nothing is selected.".into()),
        _ => Availability::Enabled,
    };
    let commands = [
        Command::new("files.cut", "Cut", Cut)
            .icon(IconName::Cut)
            .enabled(selected),
        Command::new("files.copy", "Copy", Copy)
            .icon(IconName::Copy)
            .enabled(selected),
        Command::new("files.paste", "Paste", Paste)
            .icon(IconName::Paste)
            .enabled(|_, _| Availability::DisabledBecause("The clipboard has no files.".into())),
        Command::new("files.rename", "Rename", Rename)
            .icon(IconName::Rename)
            .enabled(selected),
        Command::new("files.share", "Share", Share)
            .icon(IconName::Share)
            .enabled(selected),
        Command::new("files.delete", "Delete", Delete)
            .icon(IconName::Delete)
            .enabled(selected),
        Command::new("files.new_folder", "Folder", NewFolder).icon(IconName::Folder),
        Command::new("files.select_all", "Select all", SelectAll).icon(IconName::SelectAll),
        Command::new("files.quick_look", "Quick Look", QuickLook).enabled(selected),
    ];
    for command in commands {
        register_command(command, cx);
    }

    let home = cx.new(|_| Places {
        header: None,
        items: &["home"],
        expanded: true,
    });
    let pinned = cx.new(|_| Places {
        header: Some(("nav.pinned", "Pinned")),
        items: &[
            r"C:\Users\sam\Desktop",
            r"C:\Users\sam\Downloads",
            r"C:\Users\sam\Documents",
        ],
        expanded: true,
    });
    let this_pc = cx.new(|_| Places {
        header: Some(("nav.thispc", "This PC")),
        items: &[r"C:\", r"D:\"],
        expanded: true,
    });
    register_nav_section(0, home, cx);
    register_nav_section(100, pinned, cx);
    register_nav_section(200, this_pc, cx);
}

struct PlaceholderTab {
    /// Every place it was at, and which of them it shows.
    history: Vec<usize>,
    current: usize,
    /// Whether the made-up item is selected.
    selected: bool,
    searched: Option<SharedString>,
    search: SearchState,
    searching: Option<Task<()>>,
    row_bounds: BoundsProbe,
    workbench: WeakEntity<Workbench>,
    focus_handle: FocusHandle,
}

impl EventEmitter<TabEvent> for PlaceholderTab {}

impl Focusable for PlaceholderTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PlaceholderTab {
    fn new(place: usize, workbench: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        Self {
            history: vec![place],
            current: 0,
            selected: false,
            searched: None,
            search: SearchState::default(),
            searching: None,
            row_bounds: BoundsProbe::new(),
            workbench,
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    fn index(&self) -> usize {
        self.history[self.current]
    }

    fn place(&self) -> &'static Place {
        at(self.index())
    }

    /// The places from the outermost to the current one.
    fn trail(&self) -> Vec<usize> {
        let mut trail: Vec<usize> =
            std::iter::successors(Some(self.index()), |place| at(*place).parent).collect();
        trail.reverse();
        trail
    }

    fn go_to(&mut self, place: usize, cx: &mut Context<Self>) {
        if place != self.index() {
            self.history.truncate(self.current + 1);
            self.history.push(place);
            self.show(self.current + 1, cx);
        }
    }

    /// Shows a step of the history.
    fn show(&mut self, step: usize, cx: &mut Context<Self>) {
        if step >= self.history.len() {
            return;
        }
        self.current = step;
        self.selected = false;
        self.search_for(None, cx);
        for event in [
            TabEvent::Title,
            TabEvent::Location,
            TabEvent::Selection,
            TabEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    /// Finds more and more for a second, as a search on a slow share does.
    fn search_for(&mut self, query: Option<SharedString>, cx: &mut Context<Self>) {
        self.search.found = query.as_ref().map(|_| 0);
        self.search.running = query.is_some();
        self.searching = query.as_ref().map(|_| {
            cx.spawn(async move |tab, cx| {
                for step in 1..=10 {
                    let pause = std::time::Duration::from_millis(100);
                    cx.background_executor().timer(pause).await;
                    let updated = tab.update(cx, |tab, cx| {
                        tab.search.found = Some(step * 1214 / 10);
                        tab.search.running = step < 10;
                        cx.emit(TabEvent::Search);
                        cx.emit(TabEvent::Status);
                    });
                    if updated.is_err() {
                        return;
                    }
                }
            })
        });
        self.searched = query;
        cx.emit(TabEvent::Search);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn select(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.selected != selected {
            self.selected = selected;
            cx.emit(TabEvent::Selection);
            cx.emit(TabEvent::Status);
            cx.notify();
        }
    }

    /// Shift+F10 and the Menu key.
    fn show_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placement = Placement::Below(self.row_bounds.bounds());
        self.open_menu(placement, true, window, cx);
    }

    fn right_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.select(true, cx);
        self.open_menu(Placement::At(event.position), false, window, cx);
    }

    fn open_menu(
        &mut self,
        placement: Placement,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workbench = self.workbench.clone();
        // The commands look at the selection of this tab, which is borrowed until this handler is done.
        window.defer(cx, move |window, cx| {
            let Some(workbench) = workbench.upgrade() else {
                return;
            };
            let scope = workbench.read(cx).command_scope(window, cx);
            let verbs = [
                "files.cut",
                "files.copy",
                "files.rename",
                "files.share",
                "files.delete",
            ];
            let command = |id| MenuItem::command(id, &scope, cx).map(MenuEntry::from);
            let mut entries = vec![
                MenuEntry::IconRow(
                    verbs
                        .into_iter()
                        .filter_map(|id| MenuItem::command(id, &scope, cx))
                        .collect(),
                ),
                MenuEntry::Separator,
            ];
            entries.extend(command("files.quick_look"));
            entries.push(
                MenuItem::new("openwith", "Open with")
                    .kind(MenuItemKind::LazySubmenu(Rc::new(|_, cx| {
                        // As long as asking Windows takes for the first file of a type.
                        let time = cx
                            .background_executor()
                            .timer(std::time::Duration::from_millis(400));
                        cx.spawn(async move |_| {
                            time.await;
                            vec![MenuItem::new("chooseanotherapp", "Choose another app").into()]
                        })
                    })))
                    .into(),
            );
            entries.push(MenuEntry::Separator);
            entries.extend(command("files.select_all"));
            let options = MenuOptions {
                name: "Context menu".into(),
                placement,
                by_keyboard,
            };
            show_menu(entries, options, window, cx);
        });
    }

    fn quick_look(&mut self, _: &QuickLook, window: &mut Window, cx: &mut Context<Self>) {
        let options = OverlayOptions::panel(Placement::Center)
            .without_focus()
            .for_tab(cx.entity_id());
        let panel = cx.new(|cx| QuickLookPanel {
            focus_handle: cx.focus_handle(),
        });
        show_overlay(panel, options, window, cx);
    }
}

/// Shows how a panel leaves the keyboard in the list. The real one shows the file.
struct QuickLookPanel {
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for QuickLookPanel {}

impl Focusable for QuickLookPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickLookPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        div()
            .control("quicklook", Role::Region, "Quick Look")
            .key_context(context::QUICK_LOOK)
            .track_focus(&self.focus_handle)
            .w(px(560.))
            .h(px(360.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(metrics::SPACE_XS)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_base)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
            .type_body(&theme.fonts)
            .child(
                div()
                    .type_subtitle(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .child(FILE),
            )
            .child(
                div()
                    .text_color(colors.text_fill_color_secondary)
                    .child("Quick Look goes here. The list still has the keyboard."),
            )
    }
}

/// Shows how a feature asks something. Nothing is deleted: there is no file.
fn ask_to_delete(window: &mut Window, cx: &mut Context<PlaceholderTab>) {
    let tab = cx.weak_entity();
    let dialog = Dialog::new(
        "delete",
        "Delete \u{201C}example.pdf\u{201D} permanently?",
        "Delete permanently",
    )
    .message("You can't undo this.")
    .start_on_cancel()
    .on_answer(move |answer, _, cx| {
        if answer == DialogAnswer::Primary {
            // The tab can be gone by the time the question is answered.
            tab.update(cx, |tab, cx| tab.select(false, cx)).ok();
        }
    });
    show_dialog(dialog, window, cx);
}

impl TabItem for PlaceholderTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, _: &App) -> SharedString {
        self.place().name.into()
    }

    // A drive has a name that its path does not tell, and so has what contains it.
    fn parent_title(&self, _: &App) -> Option<SharedString> {
        let parent = self.place().parent?;
        Some(at(parent).name.into())
    }

    fn icon(&self, _: &App) -> bex_ui::IconSource {
        self.place().icon.into()
    }

    fn full_title(&self, _: &App) -> SharedString {
        self.place().address().into()
    }

    fn description(&self, cx: &App) -> SharedString {
        format!("Folder, {}", self.full_title(cx)).into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        self.place().location()
    }

    fn selection(&self, _: &App) -> TabSelection {
        // On Home, which is no folder itself, the files are somewhere else.
        let folder = self
            .place()
            .location()
            .filter(|place| !matches!(place, Location::Home | Location::ThisPc))
            .or_else(|| MADE_UP.last()?.location());
        let item = folder.and_then(|folder| {
            let mut entry = Entry::new(FILE, Kind::File);
            entry.size = FILE_SIZE;
            Some(SelectedItem {
                location: folder.child(FILE, Kind::File)?,
                entry,
            })
        });
        let selected = self.selected && item.is_some();
        let items = item.clone();
        TabSelection::new(item, selected, usize::from(selected), move || {
            items.iter().filter(|_| selected).cloned().collect()
        })
    }

    fn address(&self, _: &App) -> Option<Address> {
        let crumb = |place: usize| Crumb {
            name: at(place).name.into(),
            has_menu: known().iter().any(|other| other.parent == Some(place)),
            location: at(place).location(),
        };
        Some(Address {
            crumbs: self.trail().into_iter().map(crumb).collect(),
            text: self.place().address().into(),
        })
    }

    fn navigation(&self, _: &App) -> Navigation {
        Navigation {
            back: self.current > 0,
            forward: self.current + 1 < self.history.len(),
            up: self.place().parent.is_some(),
            refresh: true,
        }
    }

    fn history(&self, _: &App) -> History {
        let entry = |place: &usize| HistoryEntry {
            name: at(*place).name.into(),
            icon: at(*place).icon.into(),
        };
        History {
            entries: self.history.iter().map(entry).collect(),
            current: self.current,
        }
    }

    fn navigate(&mut self, to: NavigateTo, _: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back => self.show(self.current.saturating_sub(1), cx),
            NavigateTo::Forward => self.show(self.current + 1, cx),
            NavigateTo::History(step) => self.show(step, cx),
            NavigateTo::Up => {
                if let Some(parent) = self.place().parent {
                    self.go_to(parent, cx);
                }
            }
            NavigateTo::Refresh => {}
            NavigateTo::Crumb(crumb) => {
                if let Some(place) = self.trail().get(crumb).copied() {
                    self.go_to(place, cx);
                }
            }
        }
    }

    fn open_here(&mut self, request: &TabRequest, _: &mut Window, cx: &mut Context<Self>) -> bool {
        match place_of(request) {
            Some(place) => {
                self.go_to(place, cx);
                true
            }
            None => false,
        }
    }

    fn crumb_menu(
        &mut self,
        crumb: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<MenuEntry>> {
        let trail = self.trail();
        let Some(place) = trail.get(crumb).copied() else {
            return Task::ready(Vec::new());
        };
        let next = trail.get(crumb + 1).copied();
        let this = cx.weak_entity();
        let entries = known()
            .into_iter()
            .enumerate()
            .filter(|(_, other)| other.parent == Some(place))
            .map(|(index, other)| {
                let this = this.clone();
                let item = MenuItem::new(other.name.to_lowercase().replace(' ', ""), other.name)
                    .on_choose(move |_, cx| {
                        this.update(cx, |tab, cx| tab.go_to(index, cx)).ok();
                    });
                if next == Some(index) {
                    item.kind(MenuItemKind::Radio(true))
                } else {
                    item.icon(other.icon)
                }
                .into()
            })
            .collect();
        Task::ready(entries)
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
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

    fn status(&self, _: &App) -> Vec<StatusText> {
        let count = self.search.status().unwrap_or_else(|| StatusText {
            id: "count".into(),
            text: format!("{} items", self.place().items).into(),
        });
        let mut texts = vec![count];
        if self.selected {
            texts.push(StatusText {
                id: "selection".into(),
                text: "1 item selected, 3.61 MB".into(),
            });
        }
        texts
    }

    fn nav_keys(&self, _: &App) -> Vec<SharedString> {
        self.trail()
            .into_iter()
            .rev()
            .map(|place| at(place).key())
            .collect()
    }

    fn search_hint(&self, _: &App) -> Option<SharedString> {
        Some(format!("Search {}", self.place().name).into())
    }

    fn search_text(&self, _: &App) -> Option<SharedString> {
        self.searched.clone()
    }

    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.search_for(query.map(|query| query.to_owned().into()), cx);
    }

    fn search_state(&self, _: &App) -> SearchState {
        SearchState {
            scopes: vec![
                SearchScope::Subfolders,
                SearchScope::ThisFolder,
                SearchScope::ThisPc,
            ],
            ..self.search.clone()
        }
    }

    fn set_search_scope(&mut self, scope: SearchScope, _: &mut Window, cx: &mut Context<Self>) {
        self.search.scope = scope;
        self.search_for(self.searched.clone(), cx);
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        Some(match self.place().location() {
            Some(_) => Value::Null,
            None => json!({ "path": self.place().path }),
        })
    }
}

fn new_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = Vec::new();
    entries.extend(MenuItem::command("files.new_folder", scope, cx).map(MenuEntry::from));
    entries.push(MenuEntry::Separator);
    entries.push(MenuItem::new("textdocument", "Text Document").into());
    entries
}

fn sort_menu(_: &CommandScope, _: &App) -> Vec<MenuEntry> {
    let choice = |id: &'static str, name: &'static str, on| -> MenuEntry {
        MenuItem::new(id, name).kind(MenuItemKind::Radio(on)).into()
    };
    vec![
        choice("name", "Name", false),
        choice("datemodified", "Date modified", true),
        choice("type", "Type", false),
        choice("size", "Size", false),
        MenuEntry::Separator,
        choice("ascending", "Ascending", false),
        choice("descending", "Descending", true),
        MenuEntry::Separator,
        MenuItem::new("groupby", "Group by")
            .kind(MenuItemKind::Submenu(vec![
                choice("none", "None", false),
                choice("groupname", "Name", false),
                choice("groupdate", "Date modified", true),
            ]))
            .into(),
    ]
}

fn view_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let choice = |id: &'static str, name: &'static str, on| -> MenuEntry {
        MenuItem::new(id, name).kind(MenuItemKind::Radio(on)).into()
    };
    let mut entries = vec![
        choice("largeicons", "Large icons", false),
        choice("list", "List", false),
        choice("details", "Details", true),
        MenuEntry::Separator,
    ];
    entries.extend(MenuItem::command("preview.toggle", scope, cx).map(MenuEntry::from));
    entries
}

fn more_menu(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = Vec::new();
    entries.extend(MenuItem::command("files.select_all", scope, cx).map(MenuEntry::from));
    entries.push(MenuEntry::Separator);
    entries.extend(MenuItem::command("tabs.side", scope, cx).map(MenuEntry::from));
    entries
}

impl Render for PlaceholderTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let place = self.place();
        let note: SharedString = match &self.searched {
            Some(query) => format!("Results for \u{201C}{query}\u{201D} go here.").into(),
            None => "The file list goes here. Nothing on this page is real.".into(),
        };
        let row_focused = window.last_input_was_keyboard() && self.focus_handle.is_focused(window);
        div()
            .control("files", Role::List, "Files")
            .aria_description(place.path)
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|tab, _: &SelectAll, _, cx| tab.select(true, cx)))
            .on_action(cx.listener(|_, _: &Delete, window, cx| ask_to_delete(window, cx)))
            // Every key of the list leads to its only row.
            .on_action(cx.listener(|tab, _: &MoveInList, _, cx| tab.select(true, cx)))
            .on_action(cx.listener(Self::quick_look))
            .on_action(cx.listener(Self::show_context_menu))
            .on_click(cx.listener(|tab, _, _, cx| tab.select(false, cx)))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(metrics::SPACE_XS)
            .type_body(&theme.fonts)
            .child(
                div()
                    .type_subtitle(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .child(place.name),
            )
            .child(
                div()
                    .text_color(colors.text_fill_color_secondary)
                    .child(note),
            )
            .child(
                div()
                    .control("files.row:0", Role::ListItem, FILE)
                    .aria_selected(self.selected)
                    .mt(metrics::SPACE_L)
                    .flex()
                    .items_center()
                    .h(theme.sizes.row_height)
                    .px(metrics::SPACE_M)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .type_list(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .when(self.selected, |row| {
                        row.bg(colors.system_accent_color.opacity(0.2))
                    })
                    // The keyboard is in the list, and the ring is on the row it is at. A list never rings as a whole.
                    .when(row_focused, |row| row.shadow(focus_ring_shadows(&theme)))
                    .child(FILE)
                    .probe_bounds(&self.row_bounds)
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
                    .on_click(cx.listener(|tab, _, _, cx| {
                        cx.stop_propagation();
                        tab.select(true, cx);
                    })),
            )
    }
}

/// A section of the navigation pane with fixed items.
struct Places {
    /// Automation id and name. Home has no header.
    header: Option<(&'static str, &'static str)>,
    items: &'static [&'static str],
    expanded: bool,
}

impl Places {
    fn item_id(&self, place: &Place) -> SharedString {
        match self.header {
            None => format!("nav.{}", place.path).into(),
            Some(("nav.thispc", _)) => format!("nav.drive:{}", &place.path[..1]).into(),
            Some((header, _)) => format!("{header}:{}", place.name).into(),
        }
    }
}

impl NavSection for Places {
    fn nodes(&self, _: &App) -> Vec<NavNode> {
        let items = self
            .items
            .iter()
            .filter_map(|path| Some(at(find(path)?)))
            .map(|place| {
                let mut node =
                    NavNode::new(self.item_id(place), place.name, place.icon).key(place.key());
                node.location = place.location();
                // Made-up drives, one of them nearly full, to look at the meters.
                let drive = match place.path {
                    r"C:\" => Some((0.85, "71 GB free", "71 GB free of 476 GB, 85% used")),
                    r"D:\" => Some((0.95, "48 GB free", "48 GB free of 953 GB, 95% used")),
                    _ => None,
                };
                if let Some((used, free, description)) = drive {
                    node.meter = Some(used);
                    node.detail = Some(free.into());
                    node.description = Some(description.into());
                }
                node
            })
            .collect();
        match self.header {
            None => items,
            Some((id, name)) => vec![NavNode::header(id, name, self.expanded, items)],
        }
    }

    fn set_expanded(
        &mut self,
        _: &SharedString,
        expanded: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expanded = expanded;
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
        let place = self
            .items
            .iter()
            .filter_map(|path| Some(at(find(path)?)))
            .find(|place| self.item_id(place) == *id);
        if let Some(place) = place {
            workbench.update(cx, |workbench, cx| {
                workbench.open(place.request(), open_in, window, cx);
            });
        }
    }

    fn reveal(&mut self, keys: &[SharedString], _: &mut Window, cx: &mut Context<Self>) {
        if keys.iter().any(|key| {
            let mut items = self.items.iter().filter_map(|path| find(path));
            items.any(|place| at(place).key() == *key)
        }) {
            self.expanded = true;
            cx.notify();
        }
    }
}
