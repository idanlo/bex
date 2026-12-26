//! Home and This PC: drives, pinned folders and what was opened last.

use std::collections::HashMap;

use bex_core::{Entry, Location, entry::Kind};
use bex_platform::{DriveKind, IconOf};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, Label, Meter, Scrollbar, Shorten, TypeExt as _, metrics,
};
use bex_workbench::{
    AppState, OpenIn, SelectedItem, ShellLayout, StatusText, TabEvent, TabSelection,
    actions::{ListMove, ListStep, MoveInList},
    context, place_name,
};
use gpui::{
    App, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, prelude::FluentBuilder as _,
    px,
};

use crate::{
    icons::IconHandle,
    pins::{Pinned, source_text},
    places::{DRIVE_ICON, DriveInfo, NEARLY_FULL, NOT_CONNECTED, PINNED_ICON},
    recents,
    shared::Shared,
    tab::FilesTab,
    words,
};

/// A tile is at least this wide.
const TILE_MIN: Pixels = px(240.);
/// The name of a section.
const SECTION_HEIGHT: Pixels = px(36.);
/// Recent files that Home shows.
const RECENT: usize = 20;
/// The columns of the recent files besides the name, with text of the usual size.
const MODIFIED_WIDTH: Pixels = px(156.);
const LOCATION_WIDTH: Pixels = px(240.);
const SIZE_WIDTH: Pixels = px(92.);

/// What has the keyboard on the page, and what is selected. Both by id: drives come and go in front of the rest.
#[derive(Default)]
pub(crate) struct Page {
    focus: Option<SharedString>,
    selected: Option<SharedString>,
    /// Columns of tiles in the last frame, for Up and Down.
    columns: usize,
    scroll: ScrollHandle,
    /// The child of the page that each thing was in when it was drawn last, for scrolling to it.
    lines: Vec<usize>,
    /// Where the selected thing was drawn last.
    probe: BoundsProbe,
    /// The mouse button went down on a thing or a header, and not beside them.
    hit: bool,
    facts: HashMap<Location, Facts>,
    /// The files that were asked for them.
    asked: Vec<Location>,
    reading: Option<Task<()>>,
}

/// What the recent files said when a tab last asked. A new tab shows it at once, and asks again.
#[derive(Default)]
struct LastFacts(HashMap<Location, Facts>);

impl gpui::Global for LastFacts {}

/// What a recent file says besides its name.
#[derive(Clone)]
struct Facts {
    modified: SharedString,
    size: SharedString,
}

/// The parts of the page. A click on the name closes one, and it stays closed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Drives,
    Pinned,
    Recent,
}

impl Section {
    const ALL: [Self; 3] = [Self::Drives, Self::Pinned, Self::Recent];

    /// The automation id, which is also what the state remembers.
    fn id(self) -> &'static str {
        match self {
            Self::Drives => "home.drives",
            Self::Pinned => "home.pinned",
            Self::Recent => "home.recent",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Drives => "Drives",
            Self::Pinned => "Pinned",
            Self::Recent => "Recent",
        }
    }

    fn is_closed(self, cx: &App) -> bool {
        let state = Shared::of(cx).services.state.get();
        state.closed_sections.iter().any(|id| id == self.id())
    }
}

/// Something on the page that can be opened.
#[derive(Clone)]
pub(crate) enum Thing {
    Drive(DriveInfo),
    Pinned(Pinned),
    Recent(Location, SharedString),
}

impl Thing {
    pub fn location(&self) -> &Location {
        match self {
            Self::Drive(drive) => &drive.location,
            Self::Pinned(pinned) => &pinned.location,
            Self::Recent(file, _) => file,
        }
    }

    pub fn name(&self) -> SharedString {
        match self {
            Self::Drive(drive) => drive.name.clone(),
            Self::Pinned(pinned) => pinned.name.clone(),
            Self::Recent(_, name) => name.clone(),
        }
    }

    fn id(&self) -> SharedString {
        match self {
            Self::Drive(drive) => format!("home.drive:{}", drive.letter).into(),
            Self::Pinned(pinned) => format!("home.pinned:{}", pinned.id).into(),
            Self::Recent(file, _) => format!("home.recent:{file}").into(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Drive(_) => Kind::Drive,
            Self::Pinned(_) => Kind::Folder,
            Self::Recent(..) => Kind::File,
        }
    }

    fn section(&self) -> Section {
        match self {
            Self::Drive(_) => Section::Drives,
            Self::Pinned(_) => Section::Pinned,
            Self::Recent(..) => Section::Recent,
        }
    }

    pub fn item(&self) -> SelectedItem {
        SelectedItem {
            location: self.location().clone(),
            entry: Entry::new(&*self.name(), self.kind()),
        }
    }
}

/// The files that were opened last, the last one first, from Bex and from File Explorer.
fn recent(cx: &App) -> Vec<Location> {
    let shared = Shared::of(cx);
    let explorer = shared.places.read(cx).explorer_recents();
    let explorer = explorer.map_or(&[][..], |recents| &recents.files);
    recents::files(&shared.services.state.get().recent_files, explorer, RECENT)
}

impl Page {
    pub fn focus_first(&mut self) {
        (self.focus, self.selected) = (None, None);
    }

    /// Selects the drive one came up from. `root` is its name: `C:`.
    pub fn select_drive(&mut self, root: &str) {
        let letter = root.trim_end_matches(['\\', ':']);
        self.select(Some(format!("home.drive:{letter}").into()));
    }

    /// What is selected, for the history.
    pub fn selected(&self) -> Option<SharedString> {
        self.selected.clone()
    }

    pub fn select(&mut self, id: Option<SharedString>) {
        (self.focus, self.selected) = (id.clone(), id);
    }

    /// Where a menu for the selected thing opens: below its icon.
    pub fn menu_at(&self) -> gpui::Point<Pixels> {
        let bounds = self.probe.bounds();
        gpui::point(bounds.left() + px(36.), bounds.bottom())
    }
}

impl FilesTab {
    /// Everything on the page that can be selected, in the order of the screen: without the sections that are closed,
    /// and without what the search box leaves out.
    pub(crate) fn things(&self, cx: &App) -> Vec<Thing> {
        let shared = Shared::of(cx);
        let places = shared.places.read(cx);
        let mut all: Vec<Thing> = places.drives().iter().cloned().map(Thing::Drive).collect();
        if *self.place() == Location::Home {
            all.extend(places.pinned().iter().cloned().map(Thing::Pinned));
            all.extend(recent(cx).into_iter().map(|file| {
                let name = file.title().into();
                Thing::Recent(file, name)
            }));
            all.retain(|thing| !thing.section().is_closed(cx));
        }
        if let Some(search) = &self.search {
            let words = search.to_lowercase();
            all.retain(|thing| {
                let name = thing.name().to_lowercase();
                words.split_whitespace().all(|word| name.contains(word))
            });
        }
        all
    }

    /// What is selected on Home or This PC.
    pub(crate) fn selected_thing(&self, cx: &App) -> Option<Thing> {
        let id = self.page.selected.as_ref()?;
        self.things(cx).into_iter().find(|thing| thing.id() == *id)
    }

    pub(crate) fn page_selection(&self, cx: &App) -> TabSelection {
        let all = self.things(cx);
        let find = |id: &Option<SharedString>| {
            let id = id.as_ref()?;
            all.iter().find(|thing| thing.id() == *id).map(Thing::item)
        };
        let selected = find(&self.page.selected);
        let focused = find(&self.page.focus).or_else(|| all.first().map(Thing::item));
        let same = selected.is_some() && self.page.selected == self.page.focus;
        let count = usize::from(selected.is_some());
        TabSelection::new(focused, same, count, move || {
            selected.iter().cloned().collect()
        })
    }

    pub(crate) fn page_status(&self, cx: &App) -> Vec<StatusText> {
        let mut texts = Vec::new();
        let mut say = |id: &'static str, text: String| {
            texts.push(StatusText {
                id: id.into(),
                text: text.into(),
            });
        };
        let count = |count: usize, one: &str, many: &str| match count {
            1 => format!("1 {one}"),
            count => format!("{count} {many}"),
        };
        if self.search.is_some() {
            say("count", count(self.things(cx).len(), "result", "results"));
        } else {
            let places = Shared::of(cx).places.read(cx);
            say("count", count(places.drives().len(), "drive", "drives"));
            if *self.place() == Location::Home {
                say("pinned", format!("{} pinned", places.pinned().len()));
                let recent = recent(cx).len();
                say("recent", count(recent, "recent file", "recent files"));
            }
        }
        if self.selected_thing(cx).is_some() {
            say("selection", format!("{} selected", words::items(1)));
        }
        texts
    }

    /// Asks for the dates and sizes of the recent files. Only for drives in this PC: a server that is off would hold
    /// the question up for a minute.
    pub(crate) fn read_recent(&mut self, cx: &mut Context<Self>) {
        if *self.place() != Location::Home {
            return;
        }
        let shared = Shared::of(cx);
        let places = shared.places.read(cx);
        let here = |file: &Location| {
            let on = crate::places::drive_of(file);
            places.drives().iter().any(|drive| {
                matches!(drive.drive.kind, DriveKind::Fixed | DriveKind::Removable)
                    && on.as_ref() == Some(&drive.drive.root)
            })
        };
        self.page.asked = recent(cx);
        let files = self.page.asked.iter().filter(|file| here(file)).cloned();
        let files: Vec<Location> = files.collect();
        if files.is_empty() {
            return;
        }
        if self.page.facts.is_empty()
            && let Some(last) = cx.try_global::<LastFacts>()
        {
            self.page.facts = last.0.clone();
        }
        let backends = shared.services.backends.clone();
        let format = shared.services.platform.format.clone();
        let read = cx.background_spawn(async move {
            let facts = files.into_iter().filter_map(|file| {
                let entry = backends.for_location(&file).ok()?.stat(&file).ok()?;
                let facts = Facts {
                    modified: if entry.modified.is_known() {
                        format.date_time(entry.modified).into()
                    } else {
                        SharedString::default()
                    },
                    size: format.size(entry.size).into(),
                };
                Some((file, facts))
            });
            facts.collect::<HashMap<_, _>>()
        });
        self.page.reading = Some(cx.spawn(async move |this, cx| {
            let facts = read.await;
            this.update(cx, |tab, cx| {
                cx.set_global(LastFacts(facts.clone()));
                tab.page.facts = facts;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The same when there are others than the last time: File Explorer's come after the first frame.
    pub(crate) fn read_new_recent(&mut self, cx: &mut Context<Self>) {
        if *self.place() == Location::Home && self.page.asked != recent(cx) {
            self.read_recent(cx);
        }
    }

    fn choose(&mut self, thing: &Thing, cx: &mut Context<Self>) {
        self.page.select(Some(thing.id()));
        self.page_changed(cx);
    }

    pub(crate) fn choose_first_thing(&mut self, cx: &mut Context<Self>) {
        if let Some(first) = self.things(cx).first() {
            self.choose(first, cx);
            self.show_thing(0);
        }
    }

    fn page_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// A button went down on the page. On a thing, that has already answered.
    fn pressed_page(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.typed.forget();
        self.right_button = event.button == MouseButton::Right;
        if !std::mem::take(&mut self.page.hit) && self.page.selected.take().is_some() {
            self.page_changed(cx);
        }
    }

    fn page_focus(&self, all: &[Thing]) -> usize {
        let focus = self.page.focus.as_ref();
        let at = focus.and_then(|id| all.iter().position(|thing| thing.id() == *id));
        at.unwrap_or(0)
    }

    pub(crate) fn page_move(
        &mut self,
        action: &MoveInList,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.typed.forget();
        let all = self.things(cx);
        if all.is_empty() {
            return;
        }
        let focus = self.page_focus(&all);
        let kinds: Vec<Kind> = all.iter().map(Thing::kind).collect();
        // What is selected can be in a section that is closed now, or left out by the search.
        let fresh = self.selected_thing(cx).is_none();
        let to = if fresh && matches!(action.to, ListStep::Down) {
            focus
        } else {
            step(action.to, focus, &kinds, self.page.columns.max(1))
        };
        if action.how == ListMove::FocusOnly {
            self.page.focus = Some(all[to].id());
            self.page_changed(cx);
        } else {
            self.choose(&all[to], cx);
        }
        self.show_thing(to);
    }

    /// Scrolls just as far as it takes to see a thing.
    fn show_thing(&self, index: usize) {
        if index == 0 {
            // With the name of the first section above it.
            self.page.scroll.set_offset(gpui::Point::default());
        } else if let Some(line) = self.page.lines.get(index) {
            self.page.scroll.scroll_to_item(*line);
        }
    }

    /// See [`FilesTab::keep_focused_in_view`].
    pub(crate) fn keep_focused_thing_in_view(&self, cx: &App) {
        if self.page.focus.is_none() {
            return;
        }
        let focus = self.page_focus(&self.things(cx));
        let Some(line) = self.page.lines.get(focus) else {
            return;
        };
        let scroll = &self.page.scroll;
        let is_seen = (scroll.bounds_for_item(*line))
            .is_some_and(|line| (line + scroll.offset()).intersects(&scroll.bounds()));
        if is_seen {
            scroll.scroll_to_item(*line);
        }
    }

    /// Finds a thing by the start of its name.
    pub(crate) fn type_on_page(&mut self, typed: &str, cx: &mut Context<Self>) {
        let all = self.things(cx);
        let names: Vec<String> = all.iter().map(|t| t.name().to_lowercase()).collect();
        let focus = (!all.is_empty()).then(|| self.page_focus(&all));
        let fresh = self.selected_thing(cx).is_none();
        let now = cx.background_executor().now();
        let found = self.typed.add(typed, now, focus, fresh, |text, start| {
            let count = names.len();
            let mut rows = (start..start + count).map(|row| row % count);
            rows.find(|row| names[*row].starts_with(text))
        });
        if let Some(index) = found {
            self.choose(&all[index], cx);
            self.show_thing(index);
        }
    }

    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        let close = !section.is_closed(cx);
        AppState::update(cx, |state| {
            state.closed_sections.retain(|id| id != section.id());
            if close {
                state.closed_sections.push(section.id().into());
            }
        });
        self.page_changed(cx);
    }
}

/// How many tiles fit next to each other on a page this wide. Larger text needs wider ones.
fn columns_in(width: Pixels, text_scale: f32) -> usize {
    let width = width - metrics::SPACE_M - metrics::SCROLLBAR_LANE;
    let tile = TILE_MIN * text_scale;
    let columns = ((width + metrics::SPACE_XS) / (tile + metrics::SPACE_XS)).floor();
    (columns as usize).clamp(1, 6)
}

/// Where a key leads on a page of grids, one below the other. Every section starts a new row, and recent files are one
/// to a row.
fn step(step: ListStep, focus: usize, kinds: &[Kind], columns: usize) -> usize {
    let last = kinds.len().saturating_sub(1);
    // The start of each row of tiles.
    let mut starts = Vec::new();
    let mut in_row = 0;
    for (index, kind) in kinds.iter().enumerate() {
        let new_section = index == 0 || kinds[index - 1] != *kind;
        if new_section || in_row == columns || *kind == Kind::File {
            starts.push(index);
            in_row = 0;
        }
        in_row += 1;
    }
    let row = starts.partition_point(|&start| start <= focus) - 1;
    let column = focus - starts[row];
    let in_row = |row: usize| {
        let end = starts.get(row + 1).copied().unwrap_or(kinds.len());
        (starts[row] + column).min(end - 1)
    };
    match step {
        ListStep::Left => focus.saturating_sub(1),
        ListStep::Right => (focus + 1).min(last),
        ListStep::Up if row > 0 => in_row(row - 1),
        ListStep::Down if row + 1 < starts.len() => in_row(row + 1),
        ListStep::Up | ListStep::Down => focus,
        ListStep::First | ListStep::PageUp => 0,
        ListStep::Last | ListStep::PageDown => last,
    }
}

pub(crate) fn render(
    tab: &mut FilesTab,
    window: &mut Window,
    cx: &mut Context<FilesTab>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let colors = theme.colors;
    let places = Shared::of(cx).places.clone();
    if places.read(cx).scale() != tab.scale {
        // Not in the middle of drawing.
        let scale = tab.scale;
        cx.defer(move |cx| places.update(cx, |places, cx| places.set_scale(scale, cx)));
    }
    let home = *tab.place() == Location::Home;
    let all = tab.things(cx);
    let text_scale = theme.fonts.scale;
    let columns = if tab.page.columns == 0 {
        // Not drawn yet. The workbench says how much the panes beside the tab leave, so the first frame has the
        // columns that the measuring below would ask for.
        columns_in(ShellLayout::tab_width(window, cx), text_scale)
    } else {
        tab.page.columns
    };
    tab.page.columns = columns;
    let this = cx.weak_entity();
    let measure = gpui::canvas(
        move |bounds, window, _| {
            let fits = columns_in(bounds.size.width, text_scale);
            if fits != columns {
                window.on_next_frame(move |_, cx| {
                    let _ = this.update(cx, |tab, cx| {
                        tab.page.columns = fits;
                        cx.notify();
                    });
                });
            }
        },
        |_, _, _, _| {},
    );
    let focus = tab.page_focus(&all);
    let look = TileLook {
        active: tab.focus_handle.contains_focused(window, cx) && window.is_window_active(),
        ring: tab.focus_handle.is_focused(window) && window.last_input_was_keyboard(),
        focus,
        selected: tab.page.selected.clone(),
        probe: tab.page.probe.clone(),
    };
    // One icon per type, from memory after the first time.
    let recent_icons: Vec<IconHandle> = {
        let icons = Shared::of(cx).icons.clone();
        let size = (metrics::ICON_SIZE * tab.scale).round();
        let recent = all.iter().filter(|thing| thing.kind() == Kind::File);
        let types: Vec<IconOf> = recent.map(|thing| type_icon(thing.location())).collect();
        icons.update(cx, |icons, _| {
            let icon = |of| icons.get(of, f32::from(size) as u32);
            types.into_iter().map(icon).collect()
        })
    };
    let theme = cx.theme();
    let mut page = div()
        .id("home.page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&tab.page.scroll)
        .pl(metrics::SPACE_M)
        .pr(metrics::SCROLLBAR_LANE)
        .py(metrics::SPACE_XS)
        .on_mouse_down(MouseButton::Left, cx.listener(FilesTab::pressed_page))
        .on_mouse_down(MouseButton::Right, cx.listener(FilesTab::pressed_page))
        .on_mouse_up(MouseButton::Right, cx.listener(FilesTab::right_up));
    // Children of the page so far, and in which one each thing is.
    let mut count = 0;
    let mut lines = vec![0; all.len()];
    for section in Section::ALL {
        let items: Vec<(usize, &Thing)> = all
            .iter()
            .enumerate()
            .filter(|(_, thing)| thing.section() == section)
            .collect();
        if (section != Section::Drives && !home) || (items.is_empty() && tab.search.is_some()) {
            continue;
        }
        let closed = home && section.is_closed(cx);
        page = page.child(section_header(section, closed, home, cx));
        count += 1;
        if closed {
            continue;
        }
        if section == Section::Recent {
            if items.is_empty() {
                page = page.child(
                    div()
                        .px(metrics::SPACE_S)
                        .type_body(&theme.fonts)
                        .text_color(colors.text_fill_color_secondary)
                        .child("Files you open will show up here."),
                );
                continue;
            }
            page = page.child(recent_header(cx));
            count += 1;
            for ((index, thing), icon) in items.iter().zip(&recent_icons) {
                let facts = tab.page.facts.get(thing.location());
                page = page.child(recent_row(*index, thing, icon, facts, &look, cx));
                lines[*index] = count;
                count += 1;
            }
            continue;
        }
        for chunk in items.chunks(columns) {
            let tiles = chunk
                .iter()
                .map(|(index, thing)| tile(*index, thing, &look, cx));
            page = page.child(
                div()
                    .flex_none()
                    .flex()
                    .gap(metrics::SPACE_XS)
                    .pb(metrics::SPACE_XS)
                    .children(tiles)
                    // Keeps the tiles of a short row as wide as the others.
                    .children((chunk.len()..columns).map(|_| div().flex_1().min_w_0())),
            );
            for (index, _) in chunk {
                lines[*index] = count;
            }
            count += 1;
        }
    }
    if let Some(search) = tab.search.as_ref().filter(|_| all.is_empty()) {
        page = page.child(
            div()
                .p(metrics::SPACE_S)
                .type_body(&theme.fonts)
                .text_color(colors.text_fill_color_secondary)
                .child(format!("No items match \u{201C}{}\u{201D}.", search.trim())),
        );
    }
    tab.page.lines = lines;
    let scroll = tab.page.scroll.clone();
    tab.actions(div(), cx)
        .control("files", Role::List, "Files")
        .aria_description(tab.place().to_string())
        .key_context(context::FILE_LIST)
        .track_focus(&tab.focus_handle)
        .on_key_down(cx.listener(FilesTab::on_key_down))
        .relative()
        .size_full()
        .text_color(colors.text_fill_color_primary)
        .child(measure.absolute().size_full())
        .child(page)
        .child(Scrollbar::vertical("files.scroll", &scroll))
}

/// The name of a section with its chevron. On This PC there is only one, which doesn't close.
fn section_header(
    section: Section,
    closed: bool,
    can_close: bool,
    cx: &Context<FilesTab>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let colors = theme.colors;
    let line = div()
        .flex_none()
        .h(SECTION_HEIGHT)
        .flex()
        .items_center()
        .gap(metrics::SPACE_S)
        .px(metrics::SPACE_S)
        .type_body_strong(&theme.fonts);
    if !can_close {
        return line.child(section.name()).into_any_element();
    }
    let chevron = if closed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let button = div()
        .control(section.id(), Role::Button, section.name())
        .aria_expanded(!closed)
        .keep_focus_on_click()
        .flex()
        .items_center()
        .gap(metrics::SPACE_S)
        .px(metrics::SPACE_XS)
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .hover(|style| style.bg(colors.subtle_fill_color_secondary))
        .active(|style| style.bg(colors.subtle_fill_color_tertiary))
        .child(Icon::new(chevron).size(metrics::CHEVRON_SIZE))
        .child(section.name())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|tab, _, _, _| tab.page.hit = true),
        )
        .on_click(cx.listener(move |tab, _, _, cx| tab.toggle_section(section, cx)));
    line.px(metrics::SPACE_XS).child(button).into_any_element()
}

struct TileLook {
    active: bool,
    ring: bool,
    focus: usize,
    selected: Option<SharedString>,
    probe: BoundsProbe,
}

/// What a tile and a recent file have in common: the fill, the ring and what the mouse does.
fn pressable(
    index: usize,
    thing: &Thing,
    look: &TileLook,
    cx: &Context<FilesTab>,
) -> gpui::Stateful<gpui::Div> {
    let colors = cx.theme().colors;
    let selected = look.selected.as_ref() == Some(&thing.id());
    let fill = if look.active {
        colors.bex_selection_fill
    } else {
        colors.bex_selection_fill_inactive
    };
    let hover = if selected {
        fill
    } else {
        colors.subtle_fill_color_secondary
    };
    let description = match thing {
        Thing::Drive(drive) => match &drive.space {
            Some(space) => space.description.clone(),
            None if !drive.drive.connected => NOT_CONNECTED.into(),
            None => SharedString::default(),
        },
        Thing::Pinned(pinned) => match pinned.source {
            Some(source) => format!("{}, {}", pinned.inside, source_text(source)).into(),
            None => pinned.inside.clone(),
        },
        Thing::Recent(file, _) => file.to_string().into(),
    };
    div()
        .control(thing.id(), Role::ListItem, thing.name())
        .aria_selected(selected)
        .aria_description(description)
        .when(look.focus == index, |tile| tile.aria_active_descendant())
        .relative()
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .when(selected, |tile| tile.bg(fill).probe_bounds(&look.probe))
        .hover(|style| style.bg(hover))
        .when(look.ring && look.focus == index, |tile| {
            tile.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .border_1()
                    .border_color(colors.focus_stroke_color_outer),
            )
        })
        .on_mouse_down(MouseButton::Left, {
            let thing = thing.clone();
            cx.listener(move |tab, event: &MouseDownEvent, window, cx| {
                tab.page.hit = true;
                tab.choose(&thing, cx);
                if event.click_count == 2 {
                    tab.open_selected(OpenIn::Here, window, cx);
                }
            })
        })
        // The menu opens when it comes up, wherever that is on the page.
        .on_mouse_down(MouseButton::Right, {
            let thing = thing.clone();
            cx.listener(move |tab, _, _, cx| {
                tab.page.hit = true;
                tab.choose(&thing, cx);
            })
        })
        .on_mouse_down(MouseButton::Middle, {
            let thing = thing.clone();
            cx.listener(move |tab, _, window, cx| {
                tab.choose(&thing, cx);
                tab.open_selected(OpenIn::Background, window, cx);
            })
        })
}

fn tile(
    index: usize,
    thing: &Thing,
    look: &TileLook,
    cx: &Context<FilesTab>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let colors = theme.colors;
    let secondary = |text: SharedString| {
        div()
            .type_list(&theme.fonts)
            .text_color(colors.text_fill_color_secondary)
            .child(Label::new(text))
    };
    let (icon, size, texts) = match thing {
        Thing::Drive(drive) => {
            let texts = div()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_XS)
                .child(
                    div()
                        .type_list(&theme.fonts)
                        .child(place_name(&thing.id(), &drive.name)),
                )
                .children(drive.space.as_ref().map(|space| {
                    Meter::new(space.used)
                        .height(metrics::METER_HEIGHT_LARGE)
                        .critical(space.used >= NEARLY_FULL)
                }))
                .children(
                    drive
                        .space
                        .as_ref()
                        .map(|space| secondary(space.free_of.clone())),
                )
                .children((!drive.drive.connected).then(|| secondary(NOT_CONNECTED.into())));
            (drive.icon_large.source(), DRIVE_ICON, texts)
        }
        Thing::Pinned(pinned) => {
            let gone = pinned.unavailable;
            let texts = div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .type_list(&theme.fonts)
                        .when(gone, |name| {
                            name.text_color(colors.text_fill_color_disabled)
                        })
                        .child(place_name(&thing.id(), &pinned.name)), // it can be a drive
                )
                .child(secondary(match gone {
                    true => "Not available".into(),
                    false => pinned.inside.clone(),
                }));
            (pinned.icon_large.source(), PINNED_ICON, texts)
        }
        Thing::Recent(_, name) => (
            bex_ui::IconName::Folder.into(),
            PINNED_ICON,
            div().child(Label::new(name.clone())),
        ),
    };
    pressable(index, thing, look, cx)
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(metrics::SPACE_M)
        .p(metrics::SPACE_S)
        .child(Icon::new(icon).size(px(size)))
        .child(texts.flex_1().min_w_0())
}

/// The icon of a file's type. The file itself is not looked at: it can be anywhere.
fn type_icon(file: &Location) -> IconOf {
    let name = file.file_name().unwrap_or_default();
    let extension = String::from_utf8_lossy(name.as_ref().extension()).to_lowercase();
    IconOf::Extension(extension.into())
}

/// The names of the columns, and the line below them. They don't sort: the last file is always first.
fn recent_header(cx: &Context<FilesTab>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let name = |name: &'static str| Label::new(name);
    recent_cells(
        div()
            .flex_none()
            .h(theme.sizes.columnheader_height + metrics::STROKE_WIDTH)
            .border_b_1()
            .border_color(theme.colors.divider_stroke_color_default)
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_secondary),
        div().child(name("Name")),
        [name("Date modified"), name("Location"), name("Size")],
        theme.fonts.scale,
    )
}

/// Puts the four cells of a recent file into its row. The location gives way first in a narrow window.
fn recent_cells<E: gpui::ParentElement + gpui::Styled>(
    row: E,
    name: gpui::Div,
    [modified, location, size]: [Label; 3],
    text_scale: f32,
) -> E {
    let cell = |width: Pixels| div().w(width * text_scale).px(metrics::SPACE_S);
    row.flex()
        .items_center()
        .child(
            name.flex_1()
                .min_w(px(160.))
                .px(metrics::SPACE_S)
                .overflow_hidden(),
        )
        .child(cell(MODIFIED_WIDTH).flex_none().child(modified))
        .child(cell(LOCATION_WIDTH).min_w_0().child(location))
        .child(
            cell(SIZE_WIDTH)
                .flex_none()
                .flex()
                .justify_end()
                .child(size),
        )
}

fn recent_row(
    index: usize,
    thing: &Thing,
    icon: &IconHandle,
    facts: Option<&Facts>,
    look: &TileLook,
    cx: &Context<FilesTab>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let secondary = theme.colors.text_fill_color_secondary;
    let inside = thing.location().parent().map(|parent| parent.to_string());
    let (modified, size) = facts
        .map(|facts| (facts.modified.clone(), facts.size.clone()))
        .unwrap_or_default();
    let name = div()
        .flex()
        .items_center()
        .gap(metrics::SPACE_S)
        .text_color(theme.colors.text_fill_color_primary)
        .child(Icon::new(icon.source()).size(metrics::ICON_SIZE))
        .child(Label::new(thing.name()).shorten(Shorten::Middle));
    let row = pressable(index, thing, look, cx)
        .flex_none()
        .h(theme.sizes.row_height)
        .type_list(&theme.fonts)
        .tabular_digits()
        .text_color(secondary);
    recent_cells(
        row,
        name,
        [
            Label::new(modified),
            Label::new(inside.unwrap_or_default()),
            Label::new(size),
        ],
        theme.fonts.scale,
    )
}
