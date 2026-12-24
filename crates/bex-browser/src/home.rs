//! Home and This PC: drives, pinned folders and what was opened last.

use bex_core::{Entry, Location, entry::Kind};
use bex_platform::IconOf;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, Label, Meter, Scrollbar, Shorten, TypeExt as _,
    metrics,
};
use bex_workbench::{
    OpenIn, SelectedItem, TabEvent, TabSelection,
    actions::{ListMove, ListStep, MoveInList},
    context,
};
use gpui::{
    App, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels,
    Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    icons::IconHandle,
    places::{DRIVE_ICON, DriveInfo, NEARLY_FULL, PINNED_ICON, Pinned},
    shared::Shared,
    tab::FilesTab,
};

/// A tile is at least this wide.
const TILE_MIN: Pixels = px(240.);
/// The name of a section.
const SECTION_HEIGHT: Pixels = px(36.);
/// Recent files that Home shows.
const RECENT: usize = 20;

/// What has the keyboard on the page, and what is selected.
#[derive(Default)]
pub(crate) struct Page {
    focus: usize,
    selected: Option<usize>,
    /// Columns of tiles in the last frame, for Up and Down.
    columns: usize,
    scroll: ScrollHandle,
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

    fn name(&self) -> SharedString {
        match self {
            Self::Drive(drive) => drive.name.clone(),
            Self::Pinned(pinned) => pinned.name.clone(),
            Self::Recent(_, name) => name.clone(),
        }
    }

    fn id(&self) -> SharedString {
        match self {
            Self::Drive(drive) => format!("home.drive:{}", drive.letter).into(),
            Self::Pinned(pinned) => format!("home.pinned:{}", pinned.name).into(),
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

    pub fn item(&self) -> SelectedItem {
        SelectedItem {
            location: self.location().clone(),
            entry: Entry::new(&*self.name(), self.kind()),
        }
    }
}

/// Everything on the page of a place, in the order of the screen.
pub(crate) fn things(place: &Location, cx: &App) -> Vec<Thing> {
    let shared = Shared::of(cx);
    let places = shared.places.read(cx);
    let drives = places.drives().iter().cloned().map(Thing::Drive);
    if *place != Location::Home {
        return drives.collect();
    }
    let state = shared.services.state.get();
    let recent = state.recent_files.iter().take(RECENT).map(|recent| {
        let file = recent.file.0.clone();
        let name = file.title().into();
        Thing::Recent(file, name)
    });
    drives
        .chain(places.pinned().iter().cloned().map(Thing::Pinned))
        .chain(recent)
        .collect()
}

impl Page {
    pub fn focus_first(&mut self) {
        (self.focus, self.selected) = (0, None);
    }

    /// Selects the drive one came up from. `name` is its root: `C:`.
    pub fn select_drive(&mut self, name: &str, cx: &App) {
        let drives = Shared::of(cx).places.read(cx).drives();
        let found = drives
            .iter()
            .position(|drive| drive.drive.root.display().starts_with(name));
        if let Some(index) = found {
            (self.focus, self.selected) = (index, Some(index));
        }
    }

    pub fn places_changed(&mut self, _: &App) {}

    pub fn selection(&self, cx: &App) -> TabSelection {
        // The page is the same for Home and This PC up to where This PC ends.
        let all = things(&Location::Home, cx);
        let focused = all.get(self.focus).map(Thing::item);
        let selected = self
            .selected
            .and_then(|index| all.get(index))
            .map(Thing::item);
        let count = usize::from(selected.is_some());
        TabSelection::new(
            focused,
            self.selected == Some(self.focus),
            count,
            move || selected.iter().cloned().collect(),
        )
    }

    pub fn status(&self, cx: &App) -> Vec<SharedString> {
        let drives = Shared::of(cx).places.read(cx).drives().len();
        let mut texts: Vec<SharedString> = vec![match drives {
            1 => "1 drive".into(),
            drives => format!("{drives} drives").into(),
        }];
        if self.selected.is_some() {
            texts.push("1 item selected".into());
        }
        texts
    }
}

impl FilesTab {
    /// What is selected on Home or This PC.
    pub(crate) fn selected_thing(&self, cx: &App) -> Option<Thing> {
        things(self.place(), cx)
            .into_iter()
            .nth(self.page.selected?)
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        (self.page.focus, self.page.selected) = (index, Some(index));
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    pub(crate) fn page_move(
        &mut self,
        action: &MoveInList,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = things(self.place(), cx);
        let Some(last) = all.len().checked_sub(1) else {
            return;
        };
        let focus = self.page.focus.min(last);
        let kinds: Vec<Kind> = all.iter().map(Thing::kind).collect();
        let to = if self.page.selected.is_none() && matches!(action.to, ListStep::Down) {
            focus
        } else {
            step(action.to, focus, &kinds, self.page.columns.max(1))
        };
        if action.how == ListMove::FocusOnly {
            self.page.focus = to;
            cx.emit(TabEvent::Selection);
            cx.notify();
        } else {
            self.choose(to, cx);
        }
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
    let all = things(tab.place(), cx);
    let text_scale = theme.fonts.scale;
    let columns = if tab.page.columns == 0 {
        // Not drawn yet. The guess is right unless the navigation pane was resized, and then it lasts one frame.
        columns_in(
            window.viewport_size().width - metrics::NAVPANE_WIDTH,
            text_scale,
        )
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
    let look = TileLook {
        active: tab.focus_handle.contains_focused(window, cx) && window.is_window_active(),
        ring: tab.focus_handle.is_focused(window) && window.last_input_was_keyboard(),
        focus: tab.page.focus,
        selected: tab.page.selected,
    };
    let section = |name: &'static str| {
        div()
            .h(SECTION_HEIGHT)
            .flex()
            .items_center()
            .px(metrics::SPACE_S)
            .type_body_strong(&theme.fonts)
            .child(name)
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
        .py(metrics::SPACE_XS);
    let kinds = [
        (Kind::Drive, "Drives"),
        (Kind::Folder, "Pinned"),
        (Kind::File, "Recent"),
    ];
    for (kind, name) in kinds {
        let items: Vec<(usize, &Thing)> = all
            .iter()
            .enumerate()
            .filter(|(_, thing)| thing.kind() == kind)
            .collect();
        if kind != Kind::Drive && !home {
            continue;
        }
        page = page.child(section(name));
        if kind == Kind::File {
            let rows = items.iter().zip(recent_icons.iter());
            page = page.children(
                rows.map(|((index, thing), icon)| recent_row(*index, thing, icon, &look, cx)),
            );
            if items.is_empty() {
                page = page.child(
                    div()
                        .px(metrics::SPACE_S)
                        .type_body(&theme.fonts)
                        .text_color(colors.text_fill_color_secondary)
                        .child("Files you open will show up here."),
                );
            }
            continue;
        }
        let rows = items.chunks(columns).map(|chunk| {
            div()
                .flex()
                .gap(metrics::SPACE_XS)
                .pb(metrics::SPACE_XS)
                .children(
                    chunk
                        .iter()
                        .map(|(index, thing)| tile(*index, thing, &look, cx)),
                )
                // Keeps the tiles of a short row as wide as the others.
                .children((chunk.len()..columns).map(|_| div().flex_1().min_w_0()))
        });
        page = page.children(rows);
    }
    let scroll = tab.page.scroll.clone();
    tab.actions(div(), cx)
        .control("files", Role::List, "Files")
        .aria_description(tab.place().to_string())
        .key_context(context::FILE_LIST)
        .track_focus(&tab.focus_handle)
        .relative()
        .size_full()
        .text_color(colors.text_fill_color_primary)
        .child(measure.absolute().size_full())
        .child(page)
        .child(Scrollbar::vertical("files.scroll", &scroll))
}

struct TileLook {
    active: bool,
    ring: bool,
    focus: usize,
    selected: Option<usize>,
}

/// What a tile and a recent file have in common: the fill, the ring and what the mouse does.
fn pressable(
    index: usize,
    thing: &Thing,
    look: &TileLook,
    cx: &Context<FilesTab>,
) -> gpui::Stateful<gpui::Div> {
    let colors = cx.theme().colors;
    let selected = look.selected == Some(index);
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
        Thing::Drive(drive) => drive
            .space
            .as_ref()
            .map(|space| space.description.clone())
            .unwrap_or_default(),
        Thing::Pinned(pinned) => pinned.inside.clone(),
        Thing::Recent(file, _) => file.to_string().into(),
    };
    div()
        .control(thing.id(), Role::ListItem, thing.name())
        .aria_selected(selected)
        .aria_description(description)
        .when(look.focus == index, |tile| tile.aria_active_descendant())
        .relative()
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .when(selected, |tile| tile.bg(fill))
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |tab, event: &gpui::MouseDownEvent, window, cx| {
                tab.choose(index, cx);
                if event.click_count == 2 {
                    tab.open_selected(OpenIn::Here, window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |tab, _, window, cx| {
                tab.choose(index, cx);
                tab.open_selected(OpenIn::Background, window, cx);
            }),
        )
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
                        .child(Label::new(drive.name.clone())),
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
                );
            (drive.icon_large.source(), DRIVE_ICON, texts)
        }
        Thing::Pinned(pinned) => {
            let texts = div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .type_list(&theme.fonts)
                        .child(Label::new(pinned.name.clone())),
                )
                .child(secondary(pinned.inside.clone()));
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

fn recent_row(
    index: usize,
    thing: &Thing,
    icon: &IconHandle,
    look: &TileLook,
    cx: &Context<FilesTab>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let location = thing.location();
    let inside: SharedString = location
        .parent()
        .map(|parent| parent.to_string())
        .unwrap_or_default()
        .into();
    pressable(index, thing, look, cx)
        .h(theme.sizes.row_height)
        .flex()
        .items_center()
        .px(metrics::SPACE_S)
        .gap(metrics::SPACE_S)
        .type_list(&theme.fonts)
        .child(Icon::new(icon.source()).size(metrics::ICON_SIZE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Label::new(thing.name()).shorten(Shorten::Middle)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(theme.colors.text_fill_color_secondary)
                .child(Label::new(inside)),
        )
}
