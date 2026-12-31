//! The icon views: a grid of cells, each with a picture and the name below it. Only what is in sight is ever made.
//!
//! Details and the grid share everything that is not about places on the screen. What is, asks [`Lines`]: a list has lines
//! of one or more items, and scrolls by lines.

use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

use bex_settings::{FolderView, ViewMode};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, IconSource, Sizes, TypeExt as _, metrics, name_lines,
};
use gpui::{
    AnyElement, App, Context, HighlightStyle, ImageSource, IntoElement, ObjectFit,
    ParentElement as _, Pixels, RenderImage, Role, ScrollDelta, ScrollEvent, Size, Styled as _,
    StyledImage as _, StyledText, Window, canvas, container_query, div, img,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{
    groups::Piece,
    header::{FOLDER_ROOM, ROW_MARGIN},
    list::{Look, RowState, name_field},
    mouse::LIST_TOP,
    rename::Renaming,
    rows::Row,
    shared::Shared,
    tab::FilesTab,
};

/// The list asks for its first line twice, to see how high a line is, before it asks for those in sight.
const MEASURED: usize = 2;

/// How the items of a list are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lines {
    /// Items beside each other. One in Details.
    pub per_line: usize,
    /// From the top of a line to the top of the next one. More than nothing.
    pub height: Pixels,
    /// `None` in Details.
    pub cells: Option<Cells>,
    /// How high the header of a group is, in a list that has any.
    pub header: Pixels,
}

/// The cells of a grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cells {
    pub size: Size<Pixels>,
    /// The square for the picture.
    pub picture: Pixels,
}

impl Cells {
    /// From the left edge of a cell to the next one.
    pub fn pitch(&self) -> Pixels {
        self.size.width + metrics::ICON_CELL_GAP
    }

    /// The room for a name.
    pub fn text_width(&self) -> Pixels {
        self.size.width - metrics::ICON_CELL_PADDING * 2.
    }

    /// Where the name begins, from the top of the cell.
    pub fn name_top(&self) -> Pixels {
        metrics::ICON_CELL_PADDING + self.picture + metrics::ICON_NAME_GAP
    }
}

impl Lines {
    pub fn details(row_height: Pixels) -> Self {
        Self {
            per_line: 1,
            height: row_height.max(px(1.)),
            cells: None,
            header: px(0.),
        }
    }

    /// As many cells beside each other as a list of this width has room for.
    pub fn grid(picture: Pixels, width: Pixels, text_scale: f32) -> Self {
        let cells = Cells {
            size: Sizes::icon_cell(picture, text_scale),
            picture,
        };
        // As in Details, a strip at the right belongs to the folder: for its menu, and to start a selection rectangle.
        let room = width - ROW_MARGIN - FOLDER_ROOM - metrics::LIST_MARGIN_END;
        let per_line = ((room + metrics::ICON_CELL_GAP) / cells.pitch()).floor();
        Self {
            per_line: per_line.max(1.) as usize,
            height: cells.size.height + metrics::ICON_CELL_GAP,
            cells: Some(cells),
            header: px(0.),
        }
    }

    pub fn with_header(self, header: Pixels) -> Self {
        Self { header, ..self }
    }

    /// The size of the pictures, in a grid.
    pub fn picture(&self) -> Option<Pixels> {
        self.cells.map(|cells| cells.picture)
    }

    /// How many lines so many items take.
    pub fn count(&self, items: usize) -> usize {
        items.div_ceil(self.per_line)
    }

    pub fn line_of(&self, row: usize) -> usize {
        row / self.per_line
    }

    /// The top of an item, from that of the first one.
    pub fn top_of(&self, row: usize) -> Pixels {
        self.height * self.line_of(row) as f32
    }

    /// The left edge of a cell in the list.
    pub fn left_of(&self, row: usize) -> Pixels {
        let pitch = self.cells.map_or(px(0.), |cells| cells.pitch());
        ROW_MARGIN + pitch * (row % self.per_line) as f32
    }

    /// How wide a cell is.
    pub fn width(&self) -> Pixels {
        self.cells.map_or(px(0.), |cells| cells.size.width)
    }

    /// The items in some lines, of so many that there are.
    pub fn rows_in(&self, lines: Range<usize>, items: usize) -> Range<usize> {
        let end = (lines.end * self.per_line).min(items);
        (lines.start * self.per_line).min(end)..end
    }
}

impl FilesTab {
    /// How a list with this view is laid out, in the room it had when it was drawn last.
    pub(crate) fn lines_for(&self, view: &FolderView, cx: &App) -> Lines {
        let theme = cx.theme();
        let lines = match view.icons() {
            Some(size) => Lines::grid(px(size as f32), self.list_width, theme.fonts.scale),
            None => Lines::details(theme.sizes.row_height),
        };
        lines.with_header(theme.sizes.group_header_height)
    }

    /// The grid. How many cells fit beside each other is known once the list knows its width, in this very frame.
    pub(crate) fn render_grid(&self, look: Look, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tab = cx.entity();
        container_query(move |room, _, cx| tab.update(cx, |tab, cx| tab.grid_in(room, look, cx)))
    }

    fn grid_in(&mut self, room: Size<Pixels>, look: Look, cx: &mut Context<Self>) -> AnyElement {
        self.list_width = room.width;
        let Some(listing) = self.shown() else {
            return div().into_any_element();
        };
        let lines = self.lines_for(&listing.view, cx);
        let Some(listing) = self.shown_mut() else {
            return div().into_any_element();
        };
        listing.lay_out(lines);
        let count = lines.count(listing.snapshot.len());
        let scroll = listing.scroll.clone();
        let asked = Cell::new(0);
        uniform_list(
            "files.rows",
            count,
            cx.processor(move |tab: &mut Self, range: Range<usize>, window, cx| {
                asked.set(asked.get() + 1);
                if asked.get() <= MEASURED && range == (0..1) && count > 1 {
                    return vec![div().w_full().h(lines.height).into_any_element()];
                }
                let rows = tab.shown().map_or(0, |listing| listing.snapshot.len());
                let all = Piece {
                    section: 0,
                    header: false,
                    from: 0,
                    rows: lines.rows_in(range.clone(), rows),
                    lines: range,
                };
                let drawn = tab.render_lines(&[all], lines, &look, window, cx);
                drawn.into_iter().flatten().collect()
            }),
        )
        .track_scroll(&scroll)
        // One line of the wheel goes as far as in Details.
        .line_height(cx.theme().sizes.row_height)
        .size_full()
        .pt(LIST_TOP)
        .into_any_element()
    }

    /// Lines of cells, for each piece of the list on the screen.
    pub(crate) fn render_lines(
        &mut self,
        pieces: &[Piece],
        lines: Lines,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Vec<AnyElement>> {
        let tab = cx.entity_id();
        let Some(cells) = lines.cells else {
            return Vec::new();
        };
        let width = self.list_width;
        let far = self.is_on_network(cx);
        let scale = self.scale;
        let size = f32::from((cells.picture * scale).round()) as u32;
        let icons = Shared::of(cx).icons.clone();
        icons.update(cx, |icons, _| icons.show_large(size));
        self.in_grid = true;
        let ranges: Vec<_> = pieces.iter().map(|piece| piece.rows.clone()).collect();
        let in_view = self.rows_in_view(&ranges, cx);
        let wanted: Vec<_> = in_view
            .iter()
            .map(|(row, ..)| row.picture.clone())
            .collect();
        let pictures = Shared::of(cx).pictures.clone();
        let own = pictures.update(cx, |pictures, cx| {
            pictures.in_view(tab, &wanted, size, far, cx)
        });
        let mut items = in_view.iter().zip(&own);
        let mut line = |cells_in_it: usize| {
            let mut renamed = None;
            let mut children = Vec::with_capacity(cells_in_it);
            for (beside, ((row, state, renaming), own)) in
                items.by_ref().take(cells_in_it).enumerate()
            {
                let left = lines.left_of(beside);
                let picture = match own {
                    Some(own) => draw(&own.image, own.fills, own.is_thumbnail, &cells, scale, cx),
                    None => type_icon(row, &cells, scale, cx),
                };
                let hides_name = renaming.is_some();
                let cell = render_cell(row, *state, picture, hides_name, &cells, look, window, cx);
                children.push(cell.absolute().top_0().left(left).into_any_element());
                if let Some(renaming) = renaming {
                    renamed = Some(name_box(renaming, left, &cells, width, cx));
                }
            }
            // Over the names beside it: a name needs more room than a cell has.
            children.extend(renamed.map(IntoElement::into_any_element));
            div()
                .relative()
                .w_full()
                .h(lines.height)
                .children(children)
                .into_any_element()
        };
        let drawn = pieces.iter().map(|piece| {
            let inside = piece.rows.end - piece.from;
            let each = piece.lines.clone();
            each.map(|at| line(lines.rows_in(at..at + 1, inside).len()))
                .collect()
        });
        drawn.collect()
    }

    /// The tab shows rows, or nothing: no picture is fetched for it any more.
    pub(crate) fn leave_grid(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.in_grid) {
            let (tab, pictures) = (cx.entity_id(), Shared::of(cx).pictures.clone());
            pictures.update(cx, |pictures, cx| pictures.leave(tab, cx));
        }
    }

    /// Ctrl and the wheel, before the list itself hears it.
    pub(crate) fn render_wheel(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.behind.is_some() {
            return None; // the preview shows rows
        }
        let tab = cx.entity();
        let hears = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase.capture()
                        && event.modifiers.control
                        && hitbox.should_handle_scroll(window)
                    {
                        cx.stop_propagation();
                        tab.update(cx, |tab, cx| tab.wheel_zooms(event, cx));
                    }
                });
            },
        );
        Some(hears.absolute().inset_0().size_full())
    }

    fn wheel_zooms(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let turned = match event.delta {
            // What Windows is set to by itself. It says so for each notch.
            ScrollDelta::Lines(lines) => lines.y / 3.,
            ScrollDelta::Pages(pages) => pages.y,
            ScrollDelta::Pixels(pixels) => pixels.y / px(60.),
        };
        if turned * self.zoomed < 0. {
            self.zoomed = 0.; // the other way round
        }
        // A touchpad turns by small parts of a notch.
        self.zoomed += turned;
        let steps = (self.zoomed + 0.01 * turned.signum()).trunc();
        self.zoomed -= steps;
        if steps != 0. && self.pointer.marquee.is_none() {
            let mut view = self.view();
            view.zoom(steps as i32);
            self.show_as(view, cx);
        }
    }

    /// Shows the folder as one of the entries of the View menu.
    pub(crate) fn show_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.zoomed = 0.;
        let mut view = self.view();
        (view.mode, view.icon_size) = (mode, 0);
        self.show_as(view, cx);
    }

    fn show_as(&mut self, view: FolderView, cx: &mut Context<Self>) {
        if self.behind.is_none() && self.listing.is_some() {
            self.hide_tip(cx);
            self.set_view(view, cx);
        }
    }

    /// Whether a name is shortened below its picture.
    pub(crate) fn is_cut_in_cell(name: &str, cells: &Cells, window: &Window, cx: &App) -> bool {
        let fonts = &cx.theme().fonts;
        name_lines(
            name,
            metrics::ICON_NAME_LINES,
            cells.text_width(),
            fonts,
            window,
        )
        .1
    }
}

/// A picture in the middle of its square: as large as that if it was made for it, and otherwise not blown up.
fn draw(
    image: &Arc<RenderImage>,
    fills: bool,
    has_edge: bool,
    cells: &Cells,
    scale: f32,
    cx: &App,
) -> AnyElement {
    let pixels = image.size(0);
    let (wide, high) = (pixels.width.0 as f32, pixels.height.0 as f32);
    let most = f32::from(cells.picture);
    let fits = most / wide.max(high).max(1.);
    let factor = if fills { fits } else { fits.min(1. / scale) };
    // Never thinner than a line, which a picture of a very long strip would be.
    let side = |pixels: f32| px((pixels * factor).max(1.).min(most));
    let edge = has_edge.then(|| {
        div()
            .absolute()
            .inset_0()
            .border_1()
            .border_color(cx.theme().colors.card_stroke_color_default)
    });
    div()
        .relative()
        .w(side(wide))
        .h(side(high))
        .child(
            img(ImageSource::Render(image.clone()))
                .size_full()
                .object_fit(ObjectFit::Fill),
        )
        .children(edge)
        .into_any_element()
}

fn type_icon(row: &Row, cells: &Cells, scale: f32, cx: &App) -> AnyElement {
    match row.icon.source() {
        IconSource::Image(image) => draw(&image, row.icon.fills(), false, cells, scale, cx),
        glyph => Icon::new(glyph).size(cells.picture).into_any_element(),
    }
}

#[expect(clippy::too_many_arguments)]
fn render_cell(
    row: &Rc<Row>,
    state: RowState,
    picture: AnyElement,
    renamed: bool,
    cells: &Cells,
    look: &Look,
    window: &Window,
    cx: &Context<FilesTab>,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let colors = theme.colors;
    let picture = div()
        .flex_none()
        .size(cells.picture)
        .flex()
        .items_center()
        .justify_center()
        .when(row.hidden || state.cut, |picture| picture.opacity(0.5))
        .child(picture);
    let id = row.id(state.index);
    let lines = row.name_lines(cells.text_width(), theme.fonts.scale, || {
        let (width, most) = (cells.text_width(), metrics::ICON_NAME_LINES);
        name_lines(&row.name, most, width, &theme.fonts, window).0
    });
    let mark = HighlightStyle {
        background_color: Some(colors.bex_find_match_fill),
        ..HighlightStyle::default()
    };
    let matched = row.name.char_indices().nth(state.matched);
    let matched = matched.map_or(row.name.len(), |(at, _)| at);
    let name = div().w_full().children(lines.iter().map(|line| {
        let marked = line.start_of_name(matched);
        let text = div().w_full().whitespace_nowrap().text_center();
        if state.matched == 0 || marked.is_empty() {
            text.child(line.text.clone())
        } else {
            text.child(StyledText::new(line.text.clone()).with_highlights([(marked, mark)]))
        }
    }));
    let name = if look.described {
        let id = format!("{id}.name");
        name.control(id, Role::Label, row.name.clone())
            .into_any_element()
    } else {
        name.into_any_element()
    };
    look.item(row, state, cx)
        .w(cells.size.width)
        .h(cells.size.height)
        .p(metrics::ICON_CELL_PADDING)
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics::ICON_NAME_GAP)
        .type_list(&theme.fonts)
        .text_color(colors.text_fill_color_primary)
        .when(state.selected, |cell| cell.bg(look.fill(cx)))
        .child(picture)
        .when(!renamed, |cell| cell.child(name))
        .map(|cell| look.frames(cell, state, cx))
}

/// The field for a new name, below the picture and wider than a small cell.
fn name_box(
    renaming: &Renaming,
    left: Pixels,
    cells: &Cells,
    list_width: Pixels,
    cx: &Context<FilesTab>,
) -> impl IntoElement {
    let width = cells.size.width.max(metrics::ICON_RENAME_MIN_WIDTH);
    let most = list_width - metrics::LIST_MARGIN_END - width;
    let left = (left + (cells.size.width - width) / 2.)
        .min(most)
        .max(ROW_MARGIN);
    div()
        .absolute()
        .top(cells.name_top())
        .left(left)
        .w(width)
        .flex()
        .justify_center()
        .type_list(&cx.theme().fonts)
        .child(name_field(renaming, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_many_cells_as_there_is_room_for() {
        let per_line = |picture: f32, width: f32| Lines::grid(px(picture), px(width), 1.).per_line;
        // 4 at the left, 24 for the folder and 16 for the scroll bar.
        assert_eq!(per_line(96., 44. + 3. * 112. + 2. * 4.), 3);
        assert_eq!(per_line(96., 44. + 3. * 112. + 2. * 4. - 1.), 2);
        assert_eq!(per_line(256., 100.), 1, "never none");
        assert_eq!(per_line(48., 0.), 1);
        let lines = Lines::grid(px(48.), px(44. + 88. * 10. + 4. * 9.), 1.);
        assert_eq!((lines.count(0), lines.count(1), lines.count(21)), (0, 1, 3));
        assert_eq!(lines.rows_in(1..3, 21), 10..21);
        assert_eq!(lines.rows_in(5..9, 21), 21..21);
        assert_eq!((lines.line_of(19), lines.line_of(20)), (1, 2));
        assert_eq!(lines.top_of(20), px(208.));
        assert_eq!((lines.left_of(20), lines.left_of(11)), (px(4.), px(96.)));
    }
}
