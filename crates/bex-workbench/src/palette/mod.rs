//! The command palette: everything Bex can do, open tabs and folders, by a few letters of their names.

mod matching;

use bex_core::Location;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, FieldLook, Icon, IconName, IconSource, TextField,
    TextFieldEvent, TypeExt as _, metrics,
};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    AppState, Command, Destination, OpenIn, OverlayOptions, Placement, Suggestion, TabRequest,
    Workbench,
    actions::{Activate, MoveDown, MoveUp, OpenPalette},
    addresses::suggest_place,
    context, not_found, register_action,
    registry::Registry,
    show_overlay,
};
use matching::Match;

/// Below the title bar, over the navigation row.
const TOP: Pixels = px(44.);
const WIDTH: Pixels = px(600.);
const FIELD_HEIGHT: Pixels = px(44.);
const ROW_HEIGHT: Pixels = px(36.);
/// More are reached by scrolling.
const ROWS_VISIBLE: f32 = 8.;
/// Nobody scrolls further than this instead of typing another letter.
const MOST_ROWS: usize = 60;
/// How many of the last used commands are at the top while nothing is typed.
const LAST_USED: usize = 5;
/// What is at the top before anything was used. The first row is chosen already, and nobody who presses Enter by habit
/// wants to have closed a tab.
const FIRST_TIME: [&str; 4] = ["settings.open", "tab.new", "search.focus", "address.edit"];

/// At equal fit commands come before tabs, tabs before pinned folders, and those before recent ones.
const COMMANDS: f32 = 6.;
const TABS: f32 = 4.;
const PINNED: f32 = 2.;
const RECENT: f32 = 0.;
/// Names that fit less than this part of the best one are left out.
const CLEAR: f32 = 0.5;

pub(crate) fn init(cx: &mut App) {
    register_action(
        |_: &OpenPalette, workbench, window, cx| {
            let palette = cx.new(|cx| Palette::new(workbench, window, cx));
            let options = OverlayOptions::panel(Placement::Top(TOP));
            show_overlay(palette, options, window, cx);
        },
        cx,
    );
}

/// What a row does.
#[derive(Clone)]
enum Act {
    Run(Command),
    Tab(EntityId),
    /// Text that the address bar would understand.
    Go(SharedString),
}

#[derive(Clone)]
struct Row {
    icon: Option<IconSource>,
    name: SharedString,
    /// The letters that were typed, in the name.
    found: Match,
    /// The folder a folder is in.
    detail: Option<SharedString>,
    shortcut: Option<SharedString>,
    act: Act,
}

struct Palette {
    workbench: WeakEntity<Workbench>,
    field: Entity<TextField>,
    rows: Vec<Row>,
    selected: usize,
    /// Why Enter did nothing.
    error: Option<SharedString>,
    scroll: ScrollHandle,
    /// Folders that fit are being looked up.
    looking: Option<Task<()>>,
    /// A path was chosen and is being looked at.
    going: Option<Task<()>>,
    _field: Subscription,
}

impl EventEmitter<DismissEvent> for Palette {}

impl Focusable for Palette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

/// Whether what is typed is a path or an address, and no name of anything.
fn is_path(text: &str) -> bool {
    let text = text.trim_start();
    let mut letters = text.chars();
    let is_drive =
        letters.next().is_some_and(|c| c.is_ascii_alphabetic()) && letters.next() == Some(':');
    let is_address = ["s3://", "https://", "http://"]
        .iter()
        .any(|scheme| text.starts_with(scheme));
    text.contains('\\') || is_address || text.starts_with('~') || is_drive
}

impl Palette {
    fn new(workbench: &Entity<Workbench>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextField::new("palette.input", "Type a command or folder", window, cx)
                .look(FieldLook::Bare)
                .placeholder("Type a command or folder")
        });
        let events = cx.subscribe_in(&field, window, |palette, _, event, window, cx| {
            if let TextFieldEvent::Changed = event {
                palette.typed(window, cx);
            }
        });
        let mut palette = Self {
            workbench: workbench.downgrade(),
            field,
            rows: Vec::new(),
            selected: 0,
            error: None,
            scroll: ScrollHandle::new(),
            looking: None,
            going: None,
            _field: events,
        };
        palette.rows = palette.find("", window, cx);
        palette
    }

    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.field.read(cx).text().clone();
        self.error = None;
        self.going = None;
        self.selected = 0;
        self.scroll.set_offset(gpui::Point::default());
        let old = std::mem::take(&mut self.rows);
        self.rows = self.find(&text, window, cx);
        if is_path(&text) {
            // Until the folders are there the old ones stay, so that the list does not flicker with every letter.
            let folders = old.into_iter().filter(|row| row.detail.is_some());
            self.rows.extend(folders);
        }
        self.look_up(text, window, cx);
        cx.notify();
    }

    /// The folders that the address bar would suggest.
    fn look_up(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.looking = None;
            return;
        }
        let base = self.workbench.upgrade().and_then(|workbench| {
            let workbench = workbench.read(cx);
            workbench.active_tab()?.location(cx)
        });
        let addresses = Registry::get(cx).addresses.clone();
        let folders = addresses.suggest(text.trim(), base.as_ref(), cx);
        self.looking = Some(cx.spawn_in(window, async move |palette, cx| {
            let folders = folders.await;
            let later = palette.update(cx, |palette, cx| {
                palette.show_folders(&text, folders, cx);
                let addresses = Registry::get(cx).addresses.clone();
                addresses.suggest_later(text.trim(), cx)
            });
            if let Ok(Some(later)) = later {
                let folders = later.await;
                palette
                    .update(cx, |palette, cx| palette.show_folders(&text, folders, cx))
                    .ok();
            }
        }));
    }

    fn show_folders(&mut self, typed: &str, folders: Vec<Suggestion>, cx: &mut Context<Self>) {
        if is_path(typed) {
            self.rows.truncate(1);
        }
        for folder in folders {
            let is_there = self.rows.iter().any(|row| match &row.act {
                Act::Go(text) => *text == folder.text && row.detail.is_some(),
                _ => false,
            });
            if !is_there {
                self.rows.push(folder_row(folder, None));
            }
        }
        self.rows.truncate(MOST_ROWS);
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        cx.notify();
    }

    /// Everything that is known without looking at a disk.
    fn find(&self, text: &str, window: &Window, cx: &App) -> Vec<Row> {
        let text = text.trim();
        if is_path(text) {
            return vec![Row {
                icon: Some(IconName::Forward.into()),
                name: format!("Go to {text}").into(),
                found: Match {
                    score: 0.,
                    ranges: Vec::new(),
                },
                detail: None,
                shortcut: None,
                act: Act::Go(text.to_owned().into()),
            }];
        }
        let Some(workbench) = self.workbench.upgrade() else {
            return Vec::new();
        };
        let workbench = workbench.read(cx);
        let scope = workbench.command_scope(window, cx);
        let mut commands: Vec<Row> = Command::all(cx)
            .into_iter()
            .filter(|command| command.is_enabled(&scope, cx))
            .filter_map(|command| {
                let name = command.name_now(&scope, cx);
                Some(Row {
                    icon: command.icon.map(Into::into),
                    found: matching::find(text, &name)?,
                    name,
                    detail: None,
                    shortcut: command.shortcut_now(&scope, cx),
                    act: Act::Run(command),
                })
            })
            .collect();
        let state = AppState::get(cx);
        if text.is_empty() {
            // The last used ones, then every other one by name, so that the list shows what there is.
            let mut top: Vec<&str> = state.recent_commands.iter().map(String::as_str).collect();
            top.truncate(LAST_USED);
            if top.is_empty() {
                top.extend(FIRST_TIME);
            }
            let place = |row: &Row| match &row.act {
                Act::Run(command) => top.iter().position(|id| *id == command.id),
                _ => None,
            };
            commands.sort_by_cached_key(|row| {
                (place(row).unwrap_or(top.len()), row.name.to_lowercase())
            });
            return commands;
        }

        let mut rows: Vec<(f32, Row)> = commands
            .into_iter()
            .map(|row| (row.found.score + COMMANDS, row))
            .collect();
        let titles = workbench.tab_titles(cx);
        for (index, (tab, title)) in workbench.tabs().zip(titles).enumerate() {
            if index == workbench.active_index() {
                continue;
            }
            let Some(found) = matching::find(text, &title) else {
                continue;
            };
            let row = Row {
                icon: Some(tab.icon(cx)),
                name: title,
                detail: Some("Open tab".into()),
                shortcut: None,
                act: Act::Tab(tab.entity_id()),
                found,
            };
            rows.push((row.found.score + TABS, row));
        }
        let pinned = match &Registry::get(cx).pinned_places {
            Some(pinned) => pinned(cx),
            None => {
                let places = state.pinned.iter().flatten();
                places
                    .map(|place| (place.0.title().into(), place.0.clone()))
                    .collect()
            }
        };
        let pinned = pinned
            .iter()
            .map(|(name, place)| (Some(name), place, PINNED));
        let recent = state.recent_locations.iter();
        let recent = recent.map(|place| (None, &place.0, RECENT));
        let mut seen: Vec<&Location> = Vec::new();
        for (name, place, weight) in pinned.chain(recent) {
            if seen.contains(&place) {
                continue;
            }
            seen.push(place);
            let mut folder = suggest_place(place);
            if let Some(name) = name {
                folder.name = name.clone();
            }
            if let Some(found) = matching::find(text, &folder.name) {
                rows.push((found.score + weight, folder_row(folder, Some(found))));
            }
        }
        // "rena" is in "Reopen closed tab" too, but next to "Rename" nobody means that.
        let best = rows.iter().map(|(_, row)| row.found.score);
        let enough = best.fold(0., f32::max) * CLEAR;
        rows.retain(|(_, row)| row.found.score >= enough);
        // Equal ones stay in the order above.
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        rows.truncate(MOST_ROWS);
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Down and Up go around at the ends.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        self.selected = match (self.selected, down) {
            (selected, true) => (selected + 1) % count,
            (0, false) => count - 1,
            (selected, false) => selected - 1,
        };
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let workbench = self.workbench.clone();
        match row.act.clone() {
            Act::Run(command) => {
                AppState::update(cx, |state| state.command_used(command.id));
                // The stack gives the keyboard back first, so that the command starts from where the person was.
                cx.emit(DismissEvent);
                window.defer(cx, move |window, cx| {
                    Workbench::run(command.action(), window, cx);
                });
            }
            Act::Tab(id) => {
                cx.emit(DismissEvent);
                window.defer(cx, move |window, cx| {
                    workbench
                        .update(cx, |workbench, cx| {
                            let index = workbench.tabs().position(|tab| tab.entity_id() == id);
                            if let Some(index) = index {
                                workbench.activate_tab(index, window, cx);
                            }
                        })
                        .ok();
                });
            }
            Act::Go(text) => self.go(text, window, cx),
        }
    }

    /// Goes to a place as the address bar would. The palette stays open when it leads nowhere.
    fn go(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.workbench.upgrade().and_then(|workbench| {
            let workbench = workbench.read(cx);
            workbench.active_tab()?.location(cx)
        });
        let addresses = Registry::get(cx).addresses.clone();
        let destination = addresses.resolve(&text, base.as_ref(), cx);
        self.going = Some(cx.spawn_in(window, async move |palette, cx| {
            let destination = destination.await;
            palette
                .update_in(cx, |palette, window, cx| {
                    palette.arrive(&text, destination, window, cx);
                })
                .ok();
        }));
    }

    fn arrive(
        &mut self,
        text: &str,
        destination: Result<Destination, SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (request, open_in) = match destination {
            Ok(Destination::Place { location, select }) => {
                match TabRequest::for_location(&location, cx) {
                    Some(request) => (request.select(select), OpenIn::Here),
                    None => return self.show_error(not_found(text), cx),
                }
            }
            Ok(Destination::Tab(request)) => (request, OpenIn::NewTab),
            Ok(Destination::Elsewhere) => {
                cx.emit(DismissEvent);
                return;
            }
            Err(message) => return self.show_error(message, cx),
        };
        cx.emit(DismissEvent);
        let workbench = self.workbench.clone();
        window.defer(cx, move |window, cx| {
            workbench
                .update(cx, |workbench, cx| {
                    workbench.open(request, open_in, window, cx);
                })
                .ok();
        });
    }

    fn show_error(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let is_selected = index == self.selected;
        let strong = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let name = bex_ui::name_from_left(row.name.clone());
        let in_front = name.len() - row.name.len();
        let name = StyledText::new(name).with_highlights(
            row.found
                .ranges
                .iter()
                .map(|range| (range.start + in_front..range.end + in_front, strong))
                .collect::<Vec<_>>(),
        );
        let quiet = |text: SharedString| {
            div()
                .min_w_0()
                .truncate()
                .type_list(&theme.fonts)
                .text_color(colors.text_fill_color_secondary)
                .child(bex_ui::name_from_left(text))
        };
        div()
            .control(
                format!("palette.row:{index}"),
                Role::ListItem,
                row.name.clone(),
            )
            .aria_selected(is_selected)
            .when_some(row.shortcut.clone(), |line, keys| {
                line.aria_keyshortcuts(keys)
            })
            .when_some(row.detail.clone(), |line, detail| {
                line.aria_description(detail)
            })
            .flex()
            .flex_none()
            .items_center()
            .h(ROW_HEIGHT)
            .mx(metrics::SPACE_XS)
            .px(metrics::SPACE_M)
            .gap(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .map(|line| {
                if is_selected {
                    line.bg(colors.bex_selection_fill)
                } else {
                    line.hover(|style| style.bg(colors.subtle_fill_color_secondary))
                }
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(metrics::ICON_SIZE)
                    .children(row.icon.clone().map(|icon| {
                        // As in menus: its drawing fills the whole glyph.
                        let size = match icon {
                            IconSource::Glyph(IconName::Close) => metrics::DISMISS_GLYPH_SIZE,
                            _ => metrics::ICON_SIZE,
                        };
                        Icon::new(icon).size(size)
                    })),
            )
            .child(div().flex_none().max_w(px(380.)).truncate().child(name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(row.detail.clone().map(quiet)),
            )
            .children(row.shortcut.clone().map(|keys| quiet(keys).flex_none()))
            // The keyboard stays in the field.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |palette, _, window, cx| palette.choose(index, window, cx)))
    }
}

fn folder_row(folder: Suggestion, found: Option<Match>) -> Row {
    Row {
        icon: Some(folder.icon),
        found: found.unwrap_or(Match {
            score: 0.,
            ranges: Vec::new(),
        }),
        // Without one, its whole path says where it is.
        detail: Some(folder.detail.unwrap_or_else(|| folder.text.clone())),
        name: folder.name,
        shortcut: None,
        act: Act::Go(folder.text),
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let typed = self.field.read(cx).text().clone();
        let room = window.viewport_size().width - metrics::OVERLAY_WINDOW_MARGIN * 2.;
        let sentence = |id: &'static str, role, text: SharedString| {
            div()
                .control(id, role, text.clone())
                .py(metrics::SPACE_M)
                .px(metrics::SPACE_L)
                .child(text)
        };
        let below = if let Some(message) = &self.error {
            Some(
                sentence("palette.error", Role::Alert, message.clone())
                    .text_color(colors.system_fill_color_critical),
            )
        } else if self.rows.is_empty() {
            let text = format!(
                "No commands or folders match \u{201C}{}\u{201D}.",
                typed.trim()
            );
            Some(
                sentence("palette.empty", Role::Label, text.into())
                    .text_color(colors.text_fill_color_secondary),
            )
        } else {
            None
        };
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.render_row(index, row, cx))
            .collect();

        div()
            .control("palette", Role::Dialog, "Command palette")
            .key_context(context::PALETTE)
            .on_action(cx.listener(|palette, _: &MoveDown, _, cx| palette.step(true, cx)))
            .on_action(cx.listener(|palette, _: &MoveUp, _, cx| palette.step(false, cx)))
            .on_action(cx.listener(|palette, _: &Activate, window, cx| {
                palette.choose(palette.selected, window, cx);
            }))
            .occlude()
            .flex()
            .flex_col()
            .w(WIDTH.min(room))
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(FIELD_HEIGHT)
                    .px(metrics::SPACE_L)
                    .gap(metrics::SPACE_M)
                    .border_b_1()
                    .border_color(colors.divider_stroke_color_default)
                    .child(Icon::new(IconName::Search).size(metrics::ICON_SIZE))
                    .child(div().flex_1().min_w_0().child(self.field.clone())),
            )
            .children(below)
            .when(!rows.is_empty() && self.error.is_none(), |palette| {
                palette.child(
                    div()
                        .control("palette.rows", Role::List, "Results")
                        .flex()
                        .flex_col()
                        .py(metrics::SPACE_XS)
                        .max_h(ROW_HEIGHT * ROWS_VISIBLE + metrics::SPACE_XS * 2.)
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .children(rows),
                )
            })
    }
}
