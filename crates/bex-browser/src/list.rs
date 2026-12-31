//! The list itself, and its rows in Details. The icon views are in `grid.rs`.

use std::{ops::Range, rc::Rc};

use bex_core::dir::{LoadState, RowCache};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, LIST, Label, ProgressBar, Scrollbar, Shorten,
    TypeExt as _, metrics,
};
use bex_workbench::context;
use gpui::{
    AnyElement, App, Context, Div, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    ListHorizontalSizingBehavior, MouseButton, ParentElement as _, Pixels, Role, ScrollEvent,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, StyledText, Window,
    anchored, deferred, div, prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{
    header::{self, ColumnLayout, ROW_MARGIN},
    listing::Listing,
    messages,
    mouse::LIST_TOP,
    rename::Renaming,
    rows::{self, Preparing, Row},
    shared::Shared,
    tab::{FilesTab, Slow},
};

/// Rows from the end at which the next part of a large S3 folder is asked for.
const NEAR_END: usize = 200;

/// How an item looks besides its texts.
#[derive(Clone)]
pub(crate) struct Look {
    columns: Rc<[ColumnLayout]>,
    /// Of a row.
    pub width: Pixels,
    /// A list that is narrower than this scrolls sideways.
    pub needed: Pixels,
    /// The list has the keyboard and the window is in front.
    pub active: bool,
    /// The focused item shows its ring.
    pub ring: bool,
    /// Somebody reads the elements: a screen reader or a test. The cells are only described then.
    pub described: bool,
    row_count: usize,
}

impl Look {
    /// The same with the columns as they are now.
    pub fn with_columns(self, columns: &header::Columns) -> Self {
        Self {
            columns: columns.shown(),
            width: columns.width(),
            needed: columns.needed(),
            ..self
        }
    }

    /// The element of an item, with what a screen reader is told about it. Who draws it says where it is.
    pub fn item(&self, row: &Row, state: RowState, cx: &App) -> Stateful<Div> {
        let colors = cx.theme().colors;
        let hover = match (state.selected, self.active) {
            (false, _) => colors.subtle_fill_color_secondary,
            (true, true) => colors.bex_selection_fill_hover,
            (true, false) => colors.bex_selection_fill_inactive,
        };
        div()
            .control(row.id(state.index), Role::ListItem, row.name.clone())
            .aria_selected(state.selected)
            .aria_position_in_set(state.index + 1)
            .aria_size_of_set(self.row_count)
            .when(self.described, |content| {
                content.aria_description(if state.cut {
                    format!("{}, cut", row.description()).into()
                } else {
                    row.description()
                })
            })
            .when(state.focused, |content| content.aria_active_descendant())
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(move |style| style.bg(hover))
    }

    /// Behind an item that is selected.
    pub fn fill(&self, cx: &App) -> Hsla {
        let colors = cx.theme().colors;
        if self.active {
            colors.bex_selection_fill
        } else {
            colors.bex_selection_fill_inactive
        }
    }

    /// What is drawn over an item, so that it takes no room: that files would be dropped into it, and the focus ring.
    pub fn frames(&self, item: Stateful<Div>, state: RowState, cx: &App) -> Stateful<Div> {
        let colors = cx.theme().colors;
        item.when(state.drop, |item| {
            item.bg(colors.bex_selection_fill_hover)
                .child(frame(colors.accent_fill_color_default))
        })
        .when(state.focused && self.ring, |item| {
            item.child(self.ring_frame(cx))
        })
    }

    /// The focus ring.
    pub fn ring_frame(&self, cx: &App) -> Div {
        frame(cx.theme().colors.focus_stroke_color_outer)
    }
}

fn frame(color: Hsla) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .border_1()
        .border_color(color)
}

impl FilesTab {
    pub(crate) fn render_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let fonts = cx.theme().fonts.clone();
        let row_height = cx.theme().sizes.row_height;
        let lines = self.shown().map(|now| self.lines_for(&now.view, cx));
        if let Some((listing, lines)) = self.shown_mut().zip(lines) {
            listing.lay_out(lines);
        }
        let path: SharedString = self.place().to_string().into();
        let Some(listing) = self.shown() else {
            return div().into_any_element();
        };
        let (scroll, rows) = (listing.scroll.clone(), listing.snapshot.len());
        let handle = scroll.0.borrow().base_handle.clone();
        let is_grid = listing.lines.cells.is_some();
        let is_grouped = listing.plan.is_grouped();
        let sideways = !is_grid && handle.max_offset().x > px(0.);
        let message = self
            .ready()
            .and_then(|listing| messages::message(listing, self.slow, self.search.as_deref(), cx));
        let waiting = self.slow > Slow::No;
        if !is_grid || message.is_some() {
            self.leave_grid(cx);
        }
        let look = Look {
            columns: self.columns.shown(),
            width: self.columns.width(),
            needed: self.columns.needed(),
            active: self.focus_handle.contains_focused(window, cx) && window.is_window_active(),
            ring: self.focus_handle.is_focused(window) && window.last_input_was_keyboard(),
            described: window.is_a11y_active() || cfg!(test),
            row_count: rows,
        };
        let has_list = message.is_none();
        let list = has_list.then(|| {
            if is_grouped {
                return self.render_groups(look, cx).into_any_element();
            }
            if is_grid {
                return self.render_grid(look, cx).into_any_element();
            }
            uniform_list(
                "files.rows",
                rows,
                cx.processor(move |tab: &mut Self, range: Range<usize>, _, cx| {
                    // The header has found out since how much room there is.
                    let look = look.clone().with_columns(&tab.columns);
                    tab.render_rows(range, &look, cx)
                }),
            )
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .track_scroll(&scroll)
            // One line of the wheel is one row. The rows set their own height of a line again.
            .line_height(row_height)
            .size_full()
            .pt(LIST_TOP)
            // The last row ends above the bar at the bottom.
            .when(sideways, |list| list.pb(metrics::SCROLLBAR_LANE))
            .into_any_element()
        });
        let list = self
            .actions(div(), cx)
            .control("files", Role::List, "Files")
            .aria_description(path)
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .type_list(&fonts)
            .child(
                div()
                    .id("files.body")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::left_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::middle_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::right_down))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::right_up))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::left_up))
                    .on_drag_move(cx.listener(Self::dragged_over))
                    .on_mouse_move(cx.listener(Self::pointer_over))
                    .on_hover(cx.listener(|tab, over: &bool, _, cx| {
                        if !over {
                            tab.hide_tip(cx);
                        }
                    }))
                    .on_scroll(cx.listener(|tab, _: &ScrollEvent, _, cx| tab.hide_tip(cx)))
                    .children(self.render_wheel(cx))
                    .children(list)
                    .children(self.render_pointer(cx))
                    .when(waiting, |body| {
                        body.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .child(ProgressBar::waiting("files.loading", "Loading")),
                        )
                    })
                    // The handle still has the sizes of the rows that were there before a message.
                    .when(has_list, |body| {
                        body.when(!is_grid, |body| {
                            let across = Scrollbar::horizontal("files.scroll.across", &handle);
                            body.child(across.shares_corner())
                        })
                        .child(Scrollbar::for_list("files.scroll", &scroll).shares_corner())
                    }),
            );
        // Beside the list and not in it, also what has buttons in front of it: the keys of the list would come first.
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.render_notice(cx))
            .when(!is_grid, |page| page.child(self.render_header(cx)))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .children(message.map(|message| self.render_message(message, cx))),
            )
            .into_any_element()
    }

    /// Whether the items are on another computer, or may be as far as anybody knows.
    pub(crate) fn is_on_network(&self, cx: &App) -> bool {
        let network_drives = Shared::of(cx).places.read(cx).network_letters();
        let folder = self
            .shown()
            .and_then(|listing| listing.dir.location().local());
        folder.is_none_or(|folder| rows::is_far(folder, network_drives.as_deref()))
    }

    /// Makes the texts of rows that have come into view, and asks for their icons.
    pub(crate) fn prepare(
        &mut self,
        ranges: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> Vec<Rc<Row>> {
        let shared = Shared::of(cx);
        let (services, icons) = (shared.services.clone(), shared.icons.clone());
        let show_extensions = services.settings.get().show_extensions;
        let picture = self.shown().and_then(|listing| listing.lines.picture());
        let in_grid = picture.is_some();
        let icon_size = (picture.unwrap_or(metrics::ICON_SIZE) * self.scale).round();
        let network_drives = shared.places.read(cx).network_letters();
        let is_on_network = self.is_on_network(cx);
        let Some(listing) = self.shown_mut() else {
            return Vec::new();
        };
        let within = (listing.tally.as_ref()).map(|_| listing.dir.location().clone());
        let Listing { rows, snapshot, .. } = listing;
        let tab = cx.entity_id();
        let ready: Vec<Rc<Row>> = icons.update(cx, |icons, _| {
            let mut preparing = Preparing {
                platform: &services.platform,
                icons: &mut *icons,
                network_drives: network_drives.as_deref(),
                icon_size: f32::from(icon_size) as u32,
                in_grid,
                show_extensions,
                within: within.as_ref(),
            };
            let row =
                |item| RowCache::get(rows, snapshot, item, |item| preparing.row(item)).clone();
            let items = ranges.iter().flat_map(|range| snapshot.rows(range.clone()));
            let ready: Vec<_> = items.map(row).collect();
            // Made before the drives were known, and it turns out that they are on this computer.
            if network_drives.is_some() && !is_on_network {
                icons.fetch_now(&ready);
            }
            icons.only_for(tab, &ready);
            ready
        });
        listing.fetch_icons_later(ranges, &ready, cx);
        ready
    }

    /// Before it asks for the rows on the screen, the list asks for the first one, twice, to see how high a row is.
    fn only_measures(&self, range: &Range<usize>) -> bool {
        let Some(listing) = self.shown() else {
            return false;
        };
        let shown = listing.scroll.0.borrow().last_item_size;
        let several = shown.is_some_and(|shown| shown.item.height > listing.lines.height * 2.);
        *range == (0..1) && listing.snapshot.len() > 1 && several
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.only_measures(&range) {
            let row = div()
                .w_full()
                .min_w(look.needed)
                .h(cx.theme().sizes.row_height);
            return vec![row.into_any_element()];
        }
        let in_view = self.rows_in_view(&[range], cx);
        let rows = in_view.iter();
        rows.map(|(row, state, renaming)| render_row(row, *state, *renaming, look, cx))
            .collect()
    }

    /// The items at these places, which are on the screen now, and how each of them looks. No range goes beyond a group.
    pub(crate) fn rows_in_view(
        &mut self,
        ranges: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> Vec<(Rc<Row>, RowState, Option<&Renaming>)> {
        if let Some(listing) = self.ready()
            && *listing.snapshot.state() == LoadState::Partial
            && ranges
                .last()
                .is_some_and(|range| range.end + NEAR_END >= listing.snapshot.len())
        {
            listing.dir.load_more();
        }
        let prepared = self.prepare(ranges, cx);
        let Some(listing) = self.shown() else {
            return Vec::new();
        };
        let slot = |row: usize| listing.snapshot.slot(row);
        let selected = |row: usize| slot(row).is_some_and(|slot| listing.selection.contains(slot));
        let on_header = listing.focused_header().is_some();
        let focus = listing.selection.focus().filter(|_| !on_header);
        let renaming = self.renaming.as_ref();
        let drop = self.drop_row(cx);
        let on_clipboard = Shared::of(cx).clipboard.read(cx);
        let cut = on_clipboard.cut_in(listing.location());
        // Selected rows join, but not with those of another group.
        let sections = listing.plan.sections();
        let places = ranges.iter().flat_map(|range| {
            let group = sections[listing.plan.section_of(range.start)].rows.clone();
            range.clone().map(move |index| (index, group.clone()))
        });
        places
            .zip(prepared)
            .map(|((index, group), row)| {
                let focused = focus.is_some() && slot(index) == focus;
                let state = RowState {
                    index,
                    selected: selected(index),
                    above: index > group.start && selected(index - 1),
                    below: index + 1 < group.end && selected(index + 1),
                    focused,
                    drop: drop.is_some() && slot(index) == drop,
                    matched: if focused { self.typed.matched } else { 0 },
                    cut: cut.is_some_and(|names| {
                        let item = listing.snapshot.row(index);
                        item.is_some_and(|item| names.contains(item.name.as_bytes()))
                    }),
                };
                let renaming = renaming.filter(|renaming| slot(index) == Some(renaming.slot));
                (row, state, renaming)
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RowState {
    pub index: usize,
    pub selected: bool,
    /// Whether the rows beside it are selected as well: they join.
    above: bool,
    below: bool,
    focused: bool,
    /// Letters at the start of the name that were typed.
    pub matched: usize,
    /// It is on the clipboard to be moved.
    pub cut: bool,
    /// Files are dragged over it, and would go into it.
    drop: bool,
}

pub(crate) fn render_row(
    row: &Row,
    state: RowState,
    renaming: Option<&Renaming>,
    look: &Look,
    cx: &Context<FilesTab>,
) -> AnyElement {
    let theme = cx.theme();
    let colors = theme.colors;
    let id = row.id(state.index);
    let cells = look.columns.iter().map(|column| {
        let text = match column.id {
            "name" => &row.name,
            "modified" => &row.modified,
            "type" => &row.type_name,
            "folder" => &row.folder,
            _ => &row.size,
        };
        let cell = header::place(div(), column).h_full().px(metrics::SPACE_S);
        let cell = if column.id == "name" {
            cell.flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .child(icon(row, state.cut))
                .map(|cell| match renaming {
                    Some(renaming) => cell.child(name_field(renaming, cx).flex_1()),
                    None => cell.child(name_text(text, state.matched, cx)),
                })
        } else {
            // The text is in the cell itself, in a line as high as the row: every element less counts here.
            cell.line_height(theme.sizes.row_height)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .when(column.right, |cell| cell.text_right().tabular_digits())
                .text_color(colors.text_fill_color_secondary)
                .child(text.clone())
        };
        if look.described {
            let id = format!("{id}.{}", column.id);
            cell.control(id, Role::Label, text.clone())
                .into_any_element()
        } else {
            cell.into_any_element()
        }
    });
    let content = look
        .item(row, state, cx)
        .absolute()
        .top_0()
        .left(ROW_MARGIN)
        .h_full()
        .w(look.width)
        .flex()
        .items_center()
        .line_height(LIST.scaled(theme.fonts.scale).line_height)
        .text_color(colors.text_fill_color_primary)
        .when(state.selected, |content| {
            content
                .bg(look.fill(cx))
                .when(state.above, |content| content.rounded_t(px(0.)))
                .when(state.below, |content| content.rounded_b(px(0.)))
        })
        .children(cells);
    let content = look.frames(content, state, cx);
    // The list asks its first row how wide it wants to be. That is not the length of a name, so the content, which has a
    // place of its own, has no say in it.
    div()
        .relative()
        .w_full()
        .min_w(look.needed)
        .h(theme.sizes.row_height)
        .child(content)
        .into_any_element()
}

fn icon(row: &Row, cut: bool) -> AnyElement {
    let icon = Icon::new(row.icon.source()).size(metrics::ICON_SIZE);
    if row.hidden || cut {
        div()
            .flex_none()
            .opacity(0.5)
            .child(icon)
            .into_any_element()
    } else {
        icon.into_any_element()
    }
}

/// The name while it is being typed.
pub(crate) fn name_field(renaming: &Renaming, cx: &Context<FilesTab>) -> Div {
    let problem = renaming.problem.clone();
    div()
        .min_w_0()
        // A click in the field is not a click on the row.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(renaming.field.clone())
        .children(problem.map(|problem| name_tip(problem, cx)))
}

/// What is wrong with a name that is being typed, under its field.
fn name_tip(problem: SharedString, cx: &Context<FilesTab>) -> impl IntoElement {
    let theme = cx.theme();
    let colors = theme.colors;
    // Drawn last and where there is room: the list would clip it.
    deferred(
        anchored()
            .snap_to_window_with_margin(metrics::SPACE_S)
            .child(
                div()
                    .control("files.rename.error", Role::Tooltip, problem.clone())
                    .mt(metrics::SPACE_XS)
                    .max_w(metrics::TOOLTIP_MAX_WIDTH)
                    .px(metrics::SPACE_S)
                    .py(metrics::SPACE_XS)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_1()
                    .border_color(colors.surface_stroke_color_flyout)
                    .type_list(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .child(bex_ui::Sentence::new(problem)),
            ),
    )
}

/// The name, with the letters marked that were typed to find it.
fn name_text(name: &SharedString, matched: usize, cx: &Context<FilesTab>) -> AnyElement {
    if matched == 0 {
        return Label::new(name.clone())
            .shorten(Shorten::Middle)
            .into_any_element();
    }
    let end = name
        .char_indices()
        .nth(matched)
        .map_or(name.len(), |(index, _)| index);
    let drawn = bex_ui::name_from_left(name.clone());
    let in_front = drawn.len() - name.len();
    let mark = HighlightStyle {
        background_color: Some(cx.theme().colors.bex_find_match_fill),
        ..HighlightStyle::default()
    };
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(StyledText::new(drawn).with_highlights([(in_front..in_front + end, mark)]))
        .into_any_element()
}
