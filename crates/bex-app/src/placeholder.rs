//! Something to put in the window until the Files tab exists.
//!
//! It lists real folders, so that the engine, the window and the services can be seen to work together: names and sizes,
//! history, breadcrumbs, a selection. It changes nothing on the disk. It goes away when `bex-browser` registers the real
//! `files` tab, its commands and its sections.

use std::{ops::Range, rc::Rc, sync::Arc};

use bex_core::{
    Kind, Location,
    dir::{Dir, Item, LoadState, Selection, Snapshot, ViewOptions},
};
use bex_settings::perf;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, IconName, IconSource, Scrollbar, TypeExt as _,
    focus_ring_shadows, metrics,
};
use bex_workbench::{
    Address, AppSettings, Availability, BarItem, Command, CommandBarLayout, CommandScope, History,
    HistoryEntry, MenuEntry, MenuItem, MenuOptions, NavigateTo, Navigation, NewTabEntry, OpenIn,
    Placement, StatusText, TabEvent, TabItem, TabKind, TabRequest, TabSelection, Workbench,
    actions::{ListMove, ListStep, MoveInList, ShowContextMenu},
    context, register_command, register_tab_kind, set_default_tab, show_menu,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, Entity, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, WeakEntity,
    Window, actions, div, prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{navigation::Places, services::Services};

const KIND: &str = "files";
/// The Files tab has real columns.
const DATE_WIDTH: Pixels = px(150.);
const SIZE_WIDTH: Pixels = px(90.);

actions!(
    placeholder,
    [
        Open,
        OpenInNewTab,
        Cut,
        Copy,
        Paste,
        Rename,
        Share,
        Delete,
        SelectAll
    ]
);

/// Registers the placeholder.
pub fn init(services: Services, places: Entity<Places>, cx: &mut App) {
    register_tab_kind(
        TabKind::new(KIND, 0, move |request, workbench, _, cx| {
            let place = request.location.clone().unwrap_or(Location::Home);
            let (services, places) = (services.clone(), places.clone());
            Ok(cx.new(|cx| FolderTab::new(place, services, places, workbench, cx)))
        })
        .serves(|location| {
            matches!(
                location,
                Location::Home | Location::ThisPc | Location::Local(_)
            )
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

    // They fill the bar and the menu, so that both can be looked at.
    let later = |_: &CommandScope, _: &App| {
        Availability::DisabledBecause("This comes with the Files tab.".into())
    };
    let selected = |scope: &CommandScope, cx: &App| !scope.selection(cx).is_empty();
    let commands = [
        Command::new("files.open", "Open", Open).enabled(selected),
        Command::new("files.open_in_new_tab", "Open in new tab", OpenInNewTab).enabled(selected),
        Command::new("files.cut", "Cut", Cut)
            .icon(IconName::Cut)
            .enabled(later),
        Command::new("files.copy", "Copy", Copy)
            .icon(IconName::Copy)
            .enabled(later),
        Command::new("files.paste", "Paste", Paste)
            .icon(IconName::Paste)
            .enabled(later),
        Command::new("files.rename", "Rename", Rename)
            .icon(IconName::Rename)
            .enabled(later),
        Command::new("files.share", "Share", Share)
            .icon(IconName::Share)
            .enabled(later),
        Command::new("files.delete", "Delete", Delete)
            .icon(IconName::Delete)
            .enabled(later),
        Command::new("files.select_all", "Select all", SelectAll).icon(IconName::SelectAll),
    ];
    for command in commands {
        register_command(command, cx);
    }
}

/// A folder that is being shown. Dropping it ends the listing.
struct OpenFolder {
    dir: Dir,
    /// What is on the screen.
    snapshot: Arc<Snapshot>,
    _updates: Task<()>,
}

struct FolderTab {
    services: Services,
    places: Entity<Places>,
    workbench: WeakEntity<Workbench>,
    /// Every place it was at, and which of them it shows.
    history: Vec<Location>,
    current: usize,
    /// Nothing for Home and This PC, which are no folders.
    folder: Option<OpenFolder>,
    selection: Rc<Selection>,
    list: UniformListScrollHandle,
    focus_handle: FocusHandle,
}

impl EventEmitter<TabEvent> for FolderTab {}

impl Focusable for FolderTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FolderTab {
    fn new(
        place: Location,
        services: Services,
        places: Entity<Places>,
        workbench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The name of a drive arrives later than its letter.
        cx.observe(&places, |_, _, cx| {
            cx.emit(TabEvent::Title);
            cx.emit(TabEvent::Location);
        })
        .detach();
        let mut tab = Self {
            services,
            places,
            workbench,
            history: vec![place],
            current: 0,
            folder: None,
            selection: Rc::default(),
            list: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
        };
        tab.open_folder(cx);
        tab
    }

    fn place(&self) -> &Location {
        &self.history[self.current]
    }

    /// Starts to list the current place. The rows arrive in [`Self::folder_changed`].
    fn open_folder(&mut self, cx: &mut Context<Self>) {
        self.selection = Rc::default();
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        self.folder = None;
        let place = self.place().clone();
        if matches!(place, Location::Home | Location::ThisPc) {
            return;
        }
        let view = ViewOptions {
            show_hidden: AppSettings::get(cx).show_hidden,
            ..ViewOptions::default()
        };
        let (wake, mut woken) = mpsc::unbounded();
        let dir = self.services.folders.open(place, view, move || {
            // Called on the thread that sorts. The tab may be gone.
            wake.unbounded_send(()).ok();
        });
        let updates = cx.spawn(async move |tab, cx| {
            while let Some(()) = woken.next().await {
                // Only the newest snapshot counts, however many there were.
                while woken.try_recv().is_ok() {}
                if tab.update(cx, |tab, cx| tab.folder_changed(cx)).is_err() {
                    break;
                }
            }
        });
        self.folder = Some(OpenFolder {
            snapshot: dir.snapshot(),
            dir,
            _updates: updates,
        });
    }

    fn folder_changed(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = &mut self.folder else {
            return;
        };
        let now = folder.dir.snapshot();
        let earlier = std::mem::replace(&mut folder.snapshot, now.clone());
        if earlier.is_empty() && !now.is_empty() {
            perf::mark("first rows");
        }
        if *now.state() == LoadState::Done {
            perf::mark("folder complete");
        }
        Rc::make_mut(&mut self.selection).follow(&earlier, &now);
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn go_to(&mut self, place: Location, cx: &mut Context<Self>) {
        if !self.place().is_same(&place) {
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
        self.open_folder(cx);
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

    fn change_selection(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Selection, &Snapshot),
    ) {
        if let Some(folder) = &self.folder {
            change(Rc::make_mut(&mut self.selection), &folder.snapshot);
            cx.emit(TabEvent::Selection);
            cx.emit(TabEvent::Status);
            cx.notify();
        }
    }

    /// The part of the list that is on the screen.
    fn list_area(&self) -> Bounds<Pixels> {
        self.list.0.borrow().base_handle.bounds()
    }

    fn move_in_list(&mut self, action: &MoveInList, _: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.folder.as_ref().map(|folder| folder.snapshot.clone()) else {
            return;
        };
        let last = snapshot.len().saturating_sub(1);
        let page = (self.list_area().size.height / cx.theme().sizes.row_height) as usize;
        let row = match (self.selection.focused_row(&snapshot), action.to) {
            (_, ListStep::Last) => last,
            (_, ListStep::First) | (None, _) => 0,
            (Some(row), ListStep::Up) => row.saturating_sub(1),
            (Some(row), ListStep::Down) => (row + 1).min(last),
            (Some(row), ListStep::PageUp) => row.saturating_sub(page),
            (Some(row), ListStep::PageDown) => (row + page).min(last),
            (Some(_), ListStep::Left | ListStep::Right) => return,
        };
        let how = action.how;
        self.change_selection(cx, |selection, snapshot| match how {
            ListMove::Select => selection.select(snapshot, row),
            ListMove::Extend => selection.extend_to(snapshot, row),
            ListMove::FocusOnly => selection.focus_row(snapshot, row),
            ListMove::AddRange => selection.add_range_to(snapshot, row),
        });
        self.list.scroll_to_item(row, ScrollStrategy::Nearest);
    }

    fn click(&mut self, row: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if event.click_count() == 2 {
            return self.open_selected(cx);
        }
        let modifiers = event.modifiers();
        let toggles = modifiers.secondary(cx);
        self.change_selection(cx, |selection, snapshot| match () {
            () if modifiers.shift => selection.extend_to(snapshot, row),
            () if toggles => selection.toggle(snapshot, row),
            () => selection.select(snapshot, row),
        });
    }

    /// Goes into the selected folder. Files need the shell, which comes with the Files tab.
    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = self.selection(cx).single()
            && item.entry.kind != Kind::File
        {
            self.go_to(item.location, cx);
        }
    }

    fn open_in_new_tab(&mut self, _: &OpenInNewTab, window: &mut Window, cx: &mut Context<Self>) {
        let folders: Vec<_> = self
            .selection(cx)
            .items()
            .into_iter()
            .filter(|item| item.entry.kind != Kind::File)
            .map(|item| item.location)
            .collect();
        let workbench = self.workbench.clone();
        // Opening a tab reads this one, which is borrowed until this handler is done.
        window.defer(cx, move |window, cx| {
            for folder in folders {
                workbench
                    .update(cx, |workbench, cx| {
                        workbench.open_location(folder, None, OpenIn::Background, window, cx);
                    })
                    .ok();
            }
        });
    }

    /// Shift+F10 and the Menu key.
    fn show_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut place = self.list_area();
        let row = self
            .folder
            .as_ref()
            .and_then(|folder| self.selection.focused_row(&folder.snapshot));
        if let Some(row) = row {
            let height = cx.theme().sizes.row_height;
            let scrolled = self.list.0.borrow().base_handle.offset().y;
            place.origin.y += metrics::SPACE_XS + height * row as f32 + scrolled;
            place.size.height = height;
        }
        self.open_menu(Placement::Below(place), true, window, cx);
    }

    fn right_click(
        &mut self,
        row: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.change_selection(cx, |selection, snapshot| {
            if !snapshot
                .slot(row)
                .is_some_and(|slot| selection.contains(slot))
            {
                selection.select(snapshot, row);
            }
        });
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
            let item = |id: &&str| MenuItem::command(id, &scope, cx);
            let verbs = [
                "files.cut",
                "files.copy",
                "files.rename",
                "files.share",
                "files.delete",
            ];
            let mut entries = vec![
                MenuEntry::IconRow(verbs.iter().filter_map(item).collect()),
                MenuEntry::Separator,
            ];
            let rest = ["files.open", "files.open_in_new_tab", "files.select_all"];
            entries.extend(rest.iter().filter_map(item).map(MenuEntry::from));
            let options = MenuOptions {
                name: "Context menu".into(),
                placement,
                by_keyboard,
            };
            show_menu(entries, options, window, cx);
        });
    }

    /// What is in the middle of the list when there are no rows.
    fn message(&self) -> Option<SharedString> {
        let Some(folder) = &self.folder else {
            return Some(format!("{} comes with the Files tab.", self.place().title()).into());
        };
        let snapshot = &folder.snapshot;
        match snapshot.state() {
            _ if !snapshot.is_empty() => None,
            LoadState::Loading => None,
            LoadState::Failed(error) => Some(error.to_string().into()),
            _ => Some(match snapshot.hidden() {
                0 => "This folder is empty.".into(),
                1 => "This folder has 1 hidden item.".into(),
                hidden => format!("This folder has {hidden} hidden items.").into(),
            }),
        }
    }

    fn rows(
        &mut self,
        rows: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(snapshot) = self.folder.as_ref().map(|folder| folder.snapshot.clone()) else {
            return Vec::new();
        };
        let has_focus = self.focus_handle.is_focused(window);
        let ringed = (has_focus && window.last_input_was_keyboard())
            .then(|| self.selection.focused_row(&snapshot))
            .flatten();
        let end = rows.end.min(snapshot.len());
        (rows.start..end)
            .zip(snapshot.rows(rows.start..end))
            .map(|(row, item)| self.row(row, item, has_focus, ringed == Some(row), cx))
            .collect()
    }

    fn row(
        &self,
        row: usize,
        item: Item<'_>,
        has_focus: bool,
        ringed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let format = &self.services.platform.format;
        let selected = self.selection.contains(item.slot);
        let is_file = item.kind == Kind::File;
        let size = item
            .size
            .filter(|_| is_file)
            .map(|size| format.size_in_kb(size));
        let name: SharedString = item.name.display().into_owned().into();
        div()
            .control(format!("files.row:{row}"), Role::ListItem, name.clone())
            .aria_selected(selected)
            .flex()
            .items_center()
            .gap(metrics::SPACE_S)
            .h(theme.sizes.row_height)
            .w_full()
            .px(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .when(selected, |div| {
                div.bg(if has_focus {
                    colors.bex_selection_fill
                } else {
                    colors.bex_selection_fill_inactive
                })
            })
            // The keyboard is in the list, and the ring is on the row it is at. A list never rings as a whole.
            .when(ringed, |div| div.shadow(focus_ring_shadows(&theme)))
            .child(
                div()
                    .size(metrics::ICON_SIZE)
                    .when(!is_file, |div| div.child(Icon::new(IconName::Folder))),
            )
            .child(div().flex_1().truncate().child(name))
            .child(
                div()
                    .w(DATE_WIDTH)
                    .text_color(colors.text_fill_color_secondary)
                    .child(format.date_time(item.modified)),
            )
            .child(
                div()
                    .w(SIZE_WIDTH)
                    .text_right()
                    .text_color(colors.text_fill_color_secondary)
                    .children(size),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |tab, event, window, cx| tab.right_click(row, event, window, cx)),
            )
            .on_click(cx.listener(move |tab, event, _, cx| tab.click(row, event, cx)))
            .into_any_element()
    }
}

/// The picture for a place. Real icons come with the shell service.
fn icon_of(place: &Location) -> IconSource {
    match place {
        Location::Home => IconName::Home,
        Location::ThisPc => IconName::Pc,
        Location::Local(path) if path.is_root() => IconName::Storage,
        _ => IconName::Folder,
    }
    .into()
}

impl TabItem for FolderTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, cx: &App) -> SharedString {
        self.places.read(cx).title(self.place())
    }

    fn icon(&self, _: &App) -> IconSource {
        icon_of(self.place())
    }

    fn description(&self, cx: &App) -> SharedString {
        format!("Folder, {}", self.full_title(cx)).into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        Some(self.place().clone())
    }

    fn selection(&self, _: &App) -> TabSelection {
        match &self.folder {
            Some(folder) => TabSelection::from_snapshot(&folder.snapshot, &self.selection),
            None => TabSelection::default(),
        }
    }

    fn address(&self, cx: &App) -> Option<Address> {
        let mut address = Address::from_location(self.place());
        let places = self.places.read(cx);
        for crumb in &mut address.crumbs {
            if let Some(location) = &crumb.location {
                crumb.name = places.title(location);
            }
            // The menu of a crumb reads its folder. That comes with the Files tab.
            crumb.has_menu = false;
        }
        Some(address)
    }

    fn navigation(&self, _: &App) -> Navigation {
        Navigation {
            back: self.current > 0,
            forward: self.current + 1 < self.history.len(),
            up: self.place().parent().is_some(),
            refresh: self.folder.is_some(),
        }
    }

    fn history(&self, cx: &App) -> History {
        let places = self.places.read(cx);
        let entry = |place| HistoryEntry {
            name: places.title(place),
            icon: icon_of(place),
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
                if let Some(parent) = self.place().parent() {
                    self.go_to(parent, cx);
                }
            }
            NavigateTo::Refresh => {
                if let Some(folder) = &self.folder {
                    folder.dir.refresh();
                }
            }
            NavigateTo::Crumb(crumb) => {
                if let Some(crumb) = self.place().breadcrumbs().into_iter().nth(crumb) {
                    self.go_to(crumb.location, cx);
                }
            }
        }
    }

    fn open_here(&mut self, request: &TabRequest, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.go_to(request.location.clone().unwrap_or(Location::Home), cx);
        true
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout {
            items: vec![
                BarItem::icon("files.cut"),
                BarItem::icon("files.copy"),
                BarItem::icon("files.paste"),
                BarItem::icon("files.rename"),
                BarItem::icon("files.share"),
                BarItem::icon("files.delete"),
            ],
            more: None,
            end: vec![BarItem::labelled("preview.toggle")],
        }
    }

    fn status(&self, _: &App) -> Vec<StatusText> {
        let Some(folder) = &self.folder else {
            return Vec::new();
        };
        let snapshot = &folder.snapshot;
        let format = &self.services.platform.format;
        let items = |count: usize| match count {
            1 => "1 item".into(),
            _ => format!("{} items", format.number(count as u64)),
        };
        let mut count = items(snapshot.len());
        match snapshot.state() {
            LoadState::Loading => count += ", loading\u{2026}",
            _ if snapshot.hidden() > 0 => {
                count += &format!(", {} hidden", format.number(snapshot.hidden() as u64));
            }
            _ => {}
        }
        let mut texts = vec![StatusText {
            id: "count".into(),
            text: count.into(),
        }];
        let selected = self.selection.summary(snapshot);
        if selected.files + selected.folders > 0 {
            let mut text = items(selected.files + selected.folders) + " selected";
            if selected.folders == 0 {
                text += &format!(", {}", format.size(selected.bytes));
            }
            texts.push(StatusText {
                id: "selection".into(),
                text: text.into(),
            });
        }
        texts
    }
}

impl Render for FolderTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let count = self
            .folder
            .as_ref()
            .map_or(0, |folder| folder.snapshot.len());
        div()
            .control("files", Role::List, "Files")
            .aria_description(self.place().to_string())
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|tab, _: &Open, _, cx| tab.open_selected(cx)))
            .on_action(cx.listener(Self::open_in_new_tab))
            .on_action(cx.listener(|tab, _: &SelectAll, _, cx| {
                tab.change_selection(cx, |selection, snapshot| selection.select_all(snapshot));
            }))
            .on_action(cx.listener(Self::move_in_list))
            .on_action(cx.listener(Self::show_context_menu))
            .on_click(cx.listener(|tab, _, _, cx| {
                tab.change_selection(cx, |selection, _| selection.clear());
            }))
            .relative()
            .size_full()
            .type_list(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                uniform_list("files.rows", count, cx.processor(Self::rows))
                    .track_scroll(&self.list)
                    .size_full()
                    .p(metrics::SPACE_XS)
                    .pr(metrics::SCROLLBAR_LANE),
            )
            .children(self.message().map(|message| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .type_body(&theme.fonts)
                    .child(
                        div()
                            .control("files.message", Role::Label, message.clone())
                            .child(message),
                    )
            }))
            .child(Scrollbar::for_list("files.scroll", &self.list))
    }
}
