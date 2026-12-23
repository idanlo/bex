//! Something to put in the window until the Files tab exists.
//!
//! The places here are made up and nothing reads a disk. This file shows what a feature crate does with
//! `bex-workbench`, and it goes away when `bex-files` registers the real `files` tab, its commands and its sections.

use bex_ui::{
    ActiveTheme as _, ControlExt as _, IconName, TypeExt as _, focus_ring_shadows, metrics,
};
use bex_workbench::{
    Address, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, Crumb, Dialog,
    DialogAnswer, MenuEntry, MenuItem, MenuItemKind, NavNode, NavSection, NavigateTo, Navigation,
    NewTabEntry, OpenIn, StatusText, TabEvent, TabItem, TabKind, TabPosition, TabRequest,
    Workbench, context, register_command, register_nav_section, register_tab_kind, set_default_tab,
    show_dialog,
};
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, actions, div,
    prelude::FluentBuilder as _,
};
use serde_json::{Value, json};

const KIND: &str = "files";

actions!(
    placeholder,
    [
        Cut, Copy, Paste, Rename, Share, Delete, NewFolder, SelectAll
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

const PLACES: &[Place] = &[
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

fn find(path: &str) -> Option<usize> {
    PLACES.iter().position(|place| place.path == path)
}

fn request(path: &str) -> TabRequest {
    TabRequest::with_state(KIND, json!({ "path": path }))
}

/// Reads the place from the state of a tab. Home when there is none.
fn read_state(state: Option<&Value>) -> Option<usize> {
    match state {
        None => Some(0),
        Some(state) => find(state.get("path")?.as_str()?),
    }
}

/// Registers the placeholder.
pub fn init(cx: &mut App) {
    register_tab_kind(
        TabKind::new(KIND, 0, |state, workbench, _, cx| {
            let place =
                read_state(state).ok_or_else(|| anyhow::anyhow!("no such place: {state:?}"))?;
            Ok(cx.new(|cx| PlaceholderTab::new(place, workbench, cx)))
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

    let selected = |scope: &CommandScope, cx: &App| {
        scope
            .tab_as::<PlaceholderTab>()
            .is_some_and(|tab| tab.read(cx).selected)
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
            .enabled(|_, _| false),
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
    place: usize,
    /// Places before the current one, and after it when the person went back.
    back: Vec<usize>,
    forward: Vec<usize>,
    /// Whether the made-up item is selected.
    selected: bool,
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
            place,
            back: Vec::new(),
            forward: Vec::new(),
            selected: false,
            workbench,
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    /// The places from the outermost to the current one.
    fn trail(&self) -> Vec<usize> {
        let mut trail: Vec<usize> =
            std::iter::successors(Some(self.place), |place| PLACES[*place].parent).collect();
        trail.reverse();
        trail
    }

    fn go_to(&mut self, place: usize, cx: &mut Context<Self>) {
        if place != self.place {
            self.back.push(self.place);
            self.forward.clear();
            self.show(place, cx);
        }
    }

    fn show(&mut self, place: usize, cx: &mut Context<Self>) {
        self.place = place;
        self.selected = false;
        for event in [
            TabEvent::Title,
            TabEvent::Location,
            TabEvent::Commands,
            TabEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    fn select(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.selected != selected {
            self.selected = selected;
            cx.emit(TabEvent::Commands);
            cx.emit(TabEvent::Status);
            cx.notify();
        }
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
        PLACES[self.place].name.into()
    }

    fn parent_title(&self, _: &App) -> Option<SharedString> {
        PLACES[self.place]
            .parent
            .map(|parent| PLACES[parent].name.into())
    }

    fn icon(&self, _: &App) -> bex_ui::IconSource {
        PLACES[self.place].icon.into()
    }

    fn full_title(&self, cx: &App) -> SharedString {
        self.address(cx)
            .map(|address| address.text)
            .unwrap_or_default()
    }

    fn description(&self, cx: &App) -> SharedString {
        format!("Folder, {}", self.full_title(cx)).into()
    }

    fn address(&self, _: &App) -> Option<Address> {
        let trail = self.trail();
        Some(Address {
            crumbs: trail
                .iter()
                .map(|place| Crumb {
                    name: PLACES[*place].name.into(),
                    has_menu: PLACES.iter().any(|other| other.parent == Some(*place)),
                })
                .collect(),
            text: match PLACES[self.place].path {
                "home" | "thispc" => PLACES[self.place].name.into(),
                path => path.into(),
            },
        })
    }

    fn navigation(&self, _: &App) -> Navigation {
        Navigation {
            back: !self.back.is_empty(),
            forward: !self.forward.is_empty(),
            up: PLACES[self.place].parent.is_some(),
            refresh: true,
        }
    }

    fn navigate(&mut self, to: NavigateTo, window: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back => {
                if let Some(place) = self.back.pop() {
                    self.forward.push(self.place);
                    self.show(place, cx);
                }
            }
            NavigateTo::Forward => {
                if let Some(place) = self.forward.pop() {
                    self.back.push(self.place);
                    self.show(place, cx);
                }
            }
            NavigateTo::Up => {
                if let Some(parent) = PLACES[self.place].parent {
                    self.go_to(parent, cx);
                }
            }
            NavigateTo::Refresh => {}
            NavigateTo::Crumb { index, new_tab } => {
                let Some(place) = self.trail().get(index).copied() else {
                    return;
                };
                if new_tab {
                    let request = request(PLACES[place].path);
                    self.workbench
                        .update(cx, |workbench, cx| {
                            workbench.open_tab(
                                request,
                                TabPosition::AfterCurrent,
                                false,
                                window,
                                cx,
                            );
                        })
                        .ok();
                } else {
                    self.go_to(place, cx);
                }
            }
            NavigateTo::Text(text) => {
                if let Some(place) = find(text.trim()) {
                    self.go_to(place, cx);
                }
            }
        }
    }

    fn open_here(&mut self, state: Option<&Value>, _: &mut Window, cx: &mut Context<Self>) -> bool {
        match read_state(state) {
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
        let entries = PLACES
            .iter()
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
                menu(
                    "commands.new",
                    "New",
                    IconName::Add,
                    std::rc::Rc::new(new_menu),
                ),
                BarItem::Divider,
                BarItem::icon("files.cut"),
                BarItem::icon("files.copy"),
                BarItem::icon("files.paste"),
                BarItem::icon("files.rename"),
                BarItem::icon("files.share"),
                BarItem::icon("files.delete"),
                BarItem::Divider,
                menu(
                    "commands.sort",
                    "Sort",
                    IconName::Sort,
                    std::rc::Rc::new(sort_menu),
                ),
                menu(
                    "commands.view",
                    "View",
                    IconName::View,
                    std::rc::Rc::new(view_menu),
                ),
            ],
            more: Some(std::rc::Rc::new(more_menu)),
            end: vec![BarItem::labelled("preview.toggle")],
        }
    }

    fn status(&self, _: &App) -> Vec<StatusText> {
        let mut texts = vec![StatusText {
            id: "count".into(),
            text: format!("{} items", PLACES[self.place].items).into(),
        }];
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
            .map(|place| PLACES[place].path.into())
            .collect()
    }

    fn search_hint(&self, _: &App) -> Option<SharedString> {
        Some(format!("Search {}", PLACES[self.place].name).into())
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        Some(json!({ "path": PLACES[self.place].path }))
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
        let place = &PLACES[self.place];
        let row_focused = window.last_input_was_keyboard() && self.focus_handle.is_focused(window);
        div()
            .control("files", Role::List, "Files")
            .aria_description(place.path)
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|tab, _: &SelectAll, _, cx| tab.select(true, cx)))
            .on_action(cx.listener(|_, _: &Delete, window, cx| ask_to_delete(window, cx)))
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
                    .child("The file list goes here. Nothing on this page is real."),
            )
            .child(
                div()
                    .control("files.row:0", Role::ListItem, "example.pdf")
                    .aria_selected(self.selected)
                    .mt(metrics::SPACE_L)
                    .flex()
                    .items_center()
                    .h(metrics::ROW_HEIGHT)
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
                    .child("example.pdf")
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
            .filter_map(|path| Some(&PLACES[find(path)?]))
            .map(|place| {
                let mut node =
                    NavNode::new(self.item_id(place), place.name, place.icon).key(place.path);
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
            .filter_map(|path| Some(&PLACES[find(path)?]))
            .find(|place| self.item_id(place) == *id);
        if let Some(place) = place {
            workbench.update(cx, |workbench, cx| {
                workbench.open(request(place.path), open_in, window, cx);
            });
        }
    }

    fn reveal(&mut self, keys: &[SharedString], _: &mut Window, cx: &mut Context<Self>) {
        if keys
            .iter()
            .any(|key| self.items.iter().any(|path| *path == key.as_ref()))
        {
            self.expanded = true;
            cx.notify();
        }
    }
}
