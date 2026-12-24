//! The columns of Details, and the row of headers above them.
//!
//! The control is [`ColumnHeader`]. This file gives it the columns of the folder, makes them fit the list, and remembers
//! for the folder what a person does to them.

use std::{cmp::Reverse, rc::Rc};

use bex_core::dir::{Sort, SortBy};
use bex_settings::Column as SavedColumn;
use bex_ui::{
    ActiveTheme as _, Column, ColumnHeader, ColumnHeaderEvent, ColumnWidth, list_text_width,
    metrics,
};
use bex_workbench::{MenuEntry, MenuItem, MenuItemKind, MenuOptions, Placement, show_menu};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Point,
    ScrollHandle, SharedString, Styled as _, Window, canvas, div, point, px,
};

use crate::{rows, shared::Shared, tab::FilesTab};

/// Space before the rows and the headers: the margin of a row.
pub(crate) const ROW_MARGIN: Pixels = metrics::LIST_MARGIN_START;
/// Between the columns and the lane of the scroll bar. It belongs to the folder: in a folder that fills the list there
/// is no other place to open its menu or to start a selection rectangle.
pub(crate) const FOLDER_ROOM: Pixels = metrics::SPACE_XL;

/// While nobody has set widths, the Type column makes room for a name of this width.
const NAME_WANTED: Pixels = px(200.);
/// With less than this the Type column says nothing any more, and is left out.
const TYPE_MIN: Pixels = px(96.);
/// Rows around the visible ones that a double click on a line looks at.
const MEASURED_ROWS: usize = 5000;
/// Of these the longest texts are measured. The one with the most letters need not be the widest.
const MEASURED_TEXTS: usize = 100;

/// The column whose rows have an icon too.
const NAME: &str = "name";
/// The column that gives up its room first. The icon says most of it.
const TYPE: &str = "type";

/// The column of search results with the folder each of them is in. It comes right after the name.
const FOLDER: &str = "folder";

/// What is known about a column: its id, its name, the order it sorts by, the width it starts with, and whether it
/// stands at the right.
type Known = (&'static str, &'static str, SortBy, f32, bool);

/// Every column a folder has after the name.
const ALL: [Known; 3] = [
    ("modified", "Date modified", SortBy::Modified, 156., false),
    (TYPE, "Type", SortBy::Type, 184., false),
    ("size", "Size", SortBy::Size, 92., true),
];
const OF_RESULTS: Known = (FOLDER, "Folder", SortBy::Folder, 220., false);

fn known(id: &str) -> Option<&'static Known> {
    let mut all = ALL.iter().chain([&OF_RESULTS]);
    all.find(|(known, ..)| *known == id)
}

/// A column of Details as the rows show it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ColumnLayout {
    /// `name`, `folder`, `modified`, `type` or `size`: as in the automation ids and in the saved view.
    pub id: &'static str,
    pub width: Pixels,
    /// Numbers stand at the right.
    pub right: bool,
}

/// What a header was made for.
struct MadeFor {
    saved: Vec<SavedColumn>,
    /// The list has search results.
    results: bool,
    /// The scale of the text.
    scale: f32,
    /// The room for the columns.
    room: Pixels,
}

/// The header of a tab, and the columns as they are on the screen.
pub(crate) struct Columns {
    header: Entity<ColumnHeader>,
    /// What the rows are drawn with, from the left.
    shown: Rc<[ColumnLayout]>,
    /// The width below which the list scrolls sideways.
    needed: Pixels,
    made_for: Option<MadeFor>,
    /// There was no room for the Type column.
    type_left_out: bool,
    /// Where the list is sideways, for the header. Every folder has a scroll position of its own.
    across: ScrollHandle,
}

impl Columns {
    pub fn new(window: &mut Window, cx: &mut Context<FilesTab>) -> Self {
        let across = ScrollHandle::new();
        let header = cx.new(|cx| ColumnHeader::new("files.header", Vec::new(), cx).follow(&across));
        cx.observe(&header, |tab, _, cx| {
            tab.lay_out_columns(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&header, window, |tab, _, event, window, cx| {
            tab.on_header(event, window, cx);
        })
        .detach();
        Self {
            header,
            shown: Rc::default(),
            needed: px(0.),
            made_for: None,
            type_left_out: false,
            across,
        }
    }

    /// The columns from the left. The name is always first.
    pub fn shown(&self) -> Rc<[ColumnLayout]> {
        self.shown.clone()
    }

    /// How wide a row is: from the first column to the end of the last one.
    pub fn width(&self) -> Pixels {
        self.shown
            .iter()
            .fold(px(0.), |sum, column| sum + column.width)
    }

    /// The width below which the list scrolls sideways.
    pub fn needed(&self) -> Pixels {
        self.needed
    }
}

/// The columns for a list with this much room for them, and whether the Type column had to be left out.
///
/// Widths that a person has set stay as they are, and the list scrolls sideways when they need more. Without them the
/// name takes the room that is left, and the Type column gives up its own first: beside the preview pane or in half a
/// screen the name could not be read otherwise, and the size would be out of sight. `results`: the list has search
/// results, which have a column more.
fn columns_for(
    saved: &[SavedColumn],
    results: bool,
    scale: f32,
    room: Pixels,
) -> (Vec<Column>, bool) {
    let scaled = |width: Pixels| (width * scale).round();
    // Files on a disk can say anything.
    let own = |width: f32| (width.is_finite() && width > 0.).then(|| scaled(px(width.min(4000.))));
    let mut name = Column::main(NAME, "Name");
    name.min = scaled(name.min);
    let mut columns = vec![name];
    let mut flexible = None;
    let usual = ALL.map(|(id, ..)| (id, 0.));
    let new = results && !saved.iter().any(|column| column.id == FOLDER);
    let saved = saved
        .iter()
        .filter(|column| results || column.id != FOLDER)
        .map(|column| (column.id.as_str(), column.width))
        .chain(usual.into_iter().filter(|_| saved.is_empty()));
    let saved = new.then_some((FOLDER, 0.)).into_iter().chain(saved);
    for (id, width) in saved {
        let own = own(width);
        if id == NAME {
            if let Some(own) = own {
                columns[0].width = ColumnWidth::Fixed(own.max(columns[0].min));
            }
            continue;
        }
        let Some(&(id, title, sort_by, usual, right)) = known(id) else {
            continue;
        };
        if columns.iter().any(|column| column.key == id) {
            continue;
        }
        let width = own.unwrap_or(scaled(px(usual)));
        let mut column = Column::new(id, title, width.max(metrics::COLUMN_MIN_WIDTH));
        column.right_aligned = right;
        column.descending_first = Sort::new(sort_by).descending;
        if id == TYPE && own.is_none() {
            flexible = Some(columns.len());
        }
        columns.push(column);
    }
    let Some(flexible) = flexible else {
        return (columns, false);
    };
    let others = columns
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != flexible)
        .fold(px(0.), |sum, (_, column)| {
            sum + match column.width {
                ColumnWidth::Fill => scaled(NAME_WANTED),
                ColumnWidth::Fixed(width) => width,
            }
        });
    let left = (room - others).floor();
    let left_out = left < scaled(TYPE_MIN);
    if left_out {
        columns.remove(flexible);
    } else if let ColumnWidth::Fixed(width) = &mut columns[flexible].width {
        *width = left.min(*width);
    }
    (columns, left_out)
}

/// The columns with the widths they get in so much room: the same sum the header makes.
fn lay_out(columns: &[Column], room: Pixels) -> Rc<[ColumnLayout]> {
    let fixed = columns.iter().fold(px(0.), |sum, column| {
        sum + match column.width {
            ColumnWidth::Fill => px(0.),
            ColumnWidth::Fixed(width) => width,
        }
    });
    let id = |column: &Column| known(&column.key).map_or(NAME, |(id, ..)| *id);
    columns
        .iter()
        .map(|column| ColumnLayout {
            id: id(column),
            width: match column.width {
                ColumnWidth::Fill => (room - fixed).max(column.min),
                ColumnWidth::Fixed(width) => width,
            },
            right: column.right_aligned,
        })
        .collect()
}

impl FilesTab {
    /// The header, and the line below it.
    pub(crate) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let sort = self.view().sort;
        let sorted = if sort.by == SortBy::Name {
            Some(NAME)
        } else {
            let mut all = ALL.iter().chain([&OF_RESULTS]);
            let column = all.find(|(_, _, by, ..)| *by == sort.by);
            column.map(|(id, ..)| *id)
        };
        self.columns.header.update(cx, |header, cx| {
            header.set_sort(sorted.map(|id| (id.into(), sort.descending)), cx);
        });
        let tab = cx.weak_entity();
        div()
            .relative()
            .flex_none()
            .w_full()
            .pr(FOLDER_ROOM)
            // Before the header and the rows find their places, so that all of them have the widths of this frame.
            .child(
                canvas(
                    move |bounds, _, cx| {
                        tab.update(cx, |tab, cx| tab.fit_columns(bounds.size.width, cx))
                            .ok();
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(self.columns.header.clone())
            // The header draws its line only as far as it goes itself.
            .child(
                div()
                    .absolute()
                    .right_0()
                    .bottom_0()
                    .w(FOLDER_ROOM)
                    .h(metrics::STROKE_WIDTH)
                    .bg(cx.theme().colors.divider_stroke_color_default),
            )
            .into_any_element()
    }

    /// Gives the header the columns for a list of this width.
    fn fit_columns(&mut self, width: Pixels, cx: &mut Context<Self>) {
        let shown = self.shown();
        let results = shown.is_some_and(|listing| listing.tally.is_some());
        if let Some(listing) = shown {
            let across = listing.scroll.0.borrow().base_handle.offset().x;
            self.columns.across.set_offset(point(across, px(0.)));
        }
        let room = width - ROW_MARGIN - FOLDER_ROOM - metrics::LIST_MARGIN_END;
        let scale = cx.theme().fonts.scale;
        let saved = self.listing.as_ref().map(|listing| &listing.view.columns);
        let saved = saved.map_or(&[][..], Vec::as_slice);
        if let Some(made_for) = &self.columns.made_for
            && made_for.saved == saved
            && made_for.results == results
            && made_for.scale == scale
            && made_for.room == room
        {
            return; // also while a line is dragged: the header knows better then
        }
        let (columns, type_left_out) = columns_for(saved, results, scale, room);
        self.columns.made_for = Some(MadeFor {
            saved: saved.to_vec(),
            results,
            scale,
            room,
        });
        self.columns.type_left_out = type_left_out;
        self.columns
            .header
            .update(cx, |header, cx| header.set_columns(columns, cx));
        self.lay_out_columns(cx);
        // Whether there is a bar at the bottom was decided before this, so there is one more frame.
        let tab = cx.weak_entity();
        cx.defer(move |cx| _ = tab.update(cx, |_, cx| cx.notify()));
    }

    /// Takes over what the header has: while a line is dragged it changes with every move.
    fn lay_out_columns(&mut self, cx: &mut Context<Self>) {
        let Some(MadeFor { room, .. }) = &self.columns.made_for else {
            return; // it was never drawn
        };
        let header = self.columns.header.read(cx);
        self.columns.shown = lay_out(header.columns(), *room);
        self.columns.needed =
            ROW_MARGIN + header.row_width() + FOLDER_ROOM + metrics::LIST_MARGIN_END;
    }

    fn on_header(
        &mut self,
        event: &ColumnHeaderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ColumnHeaderEvent::Sort { column, descending } => {
                let by = known(column).map_or(SortBy::Name, |(_, _, by, ..)| *by);
                let mut view = self.view();
                view.sort = Sort {
                    descending: *descending,
                    ..Sort::new(by)
                };
                self.set_view(view, cx);
            }
            ColumnHeaderEvent::Resized | ColumnHeaderEvent::Moved => {
                let columns = self.columns_to_save(cx);
                self.save_columns(columns, cx);
            }
            ColumnHeaderEvent::Fit { column } => self.fit_column(column, window, cx),
            ColumnHeaderEvent::Menu {
                column,
                position,
                by_keyboard,
            } => self.open_header_menu(column.clone(), *position, *by_keyboard, window, cx),
        }
    }

    /// The columns as they are now, the way [`bex_settings::FolderView`] keeps them.
    fn columns_to_save(&self, cx: &Context<Self>) -> Vec<SavedColumn> {
        let scale = cx.theme().fonts.scale;
        let columns = self.columns.header.read(cx).columns().iter();
        let mut columns: Vec<_> = columns
            .map(|column| SavedColumn {
                id: column.key.to_string(),
                width: match column.width {
                    ColumnWidth::Fill => 0.,
                    ColumnWidth::Fixed(width) => f32::from(width) / scale,
                },
            })
            .collect();
        if self.columns.type_left_out {
            // It comes back when there is room for it.
            insert(&mut columns, TYPE, 0.);
        }
        columns
    }

    fn save_columns(&mut self, columns: Vec<SavedColumn>, cx: &mut Context<Self>) {
        let mut view = self.view();
        view.columns = columns;
        self.set_view(view, cx);
    }

    /// Makes a column as wide as its content.
    fn fit_column(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let services = &Shared::of(cx).services;
        let show_extensions = services.settings.get().show_extensions;
        let Some(listing) = self.ready() else {
            return;
        };
        let within = listing.tally.as_ref().map(|_| listing.location());
        let (first, _) = crate::keys::visible_rows(listing, self.row_height);
        let first = first.saturating_sub(MEASURED_ROWS / 2);
        let end = (first + MEASURED_ROWS).min(listing.snapshot.len());
        let mut texts: Vec<SharedString> = listing
            .snapshot
            .rows(first.min(end)..end)
            .map(|item| rows::text(id, &item, &services.platform, show_extensions, within))
            .collect();
        texts.sort_by_cached_key(|text| (Reverse(text.chars().count()), text.clone()));
        texts.dedup();
        texts.truncate(MEASURED_TEXTS);
        let fonts = &cx.theme().fonts;
        let widest = texts.iter().fold(px(0.), |widest, text| {
            widest.max(list_text_width(text, fonts, window))
        });
        let icon = if id == NAME {
            metrics::ICON_SIZE + metrics::SPACE_S
        } else {
            px(0.)
        };
        self.columns.header.update(cx, |header, cx| {
            header.fit(id, widest + icon, window, cx);
        });
    }

    /// The menu of the header (ux-spec.md, section 12), with the columns there are so far.
    fn open_header_menu(
        &mut self,
        column: Option<SharedString>,
        position: Point<Pixels>,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = cx.weak_entity();
        let shown = self.columns.shown();
        let mut entries: Vec<MenuEntry> = Vec::new();
        if let Some(column) = column {
            let tab = tab.clone();
            let fit = MenuItem::new("fit", "Fit this column").on_choose(move |window, cx| {
                tab.update(cx, |tab, cx| tab.fit_column(&column, window, cx))
                    .ok();
            });
            entries.push(fit.into());
        }
        let fit_all = MenuItem::new("fitall", "Fit all columns").on_choose({
            let (tab, shown) = (tab.clone(), shown.clone());
            move |window, cx| {
                tab.update(cx, |tab, cx| {
                    for column in shown.iter() {
                        tab.fit_column(column.id, window, cx);
                    }
                })
                .ok();
            }
        });
        entries.push(fit_all.into());
        entries.push(MenuEntry::Separator);
        let name = MenuItem::new(NAME, "Name").kind(MenuItemKind::Check(true));
        entries.push(name.disabled(true).into());
        if shown.iter().any(|column| column.id == FOLDER) {
            let folder = MenuItem::new(FOLDER, OF_RESULTS.1).kind(MenuItemKind::Check(true));
            entries.push(folder.disabled(true).into());
        }
        for (id, title, ..) in ALL {
            let tab = tab.clone();
            let is_shown = shown.iter().any(|column| column.id == id);
            let choice = MenuItem::new(id, title)
                .kind(MenuItemKind::Check(is_shown))
                .on_choose(move |_, cx| {
                    tab.update(cx, |tab, cx| tab.show_column(id, !is_shown, cx))
                        .ok();
                });
            entries.push(choice.into());
        }
        let options = MenuOptions {
            name: "Columns".into(),
            placement: Placement::At(position),
            by_keyboard,
        };
        window.defer(cx, move |window, cx| {
            show_menu(entries, options, window, cx);
        });
    }

    /// Shows a column or takes it away.
    fn show_column(&mut self, id: &'static str, show: bool, cx: &mut Context<Self>) {
        let mut columns = self.columns_to_save(cx);
        columns.retain(|column| column.id != id);
        if show {
            // Not "if there is room": somebody asked for it.
            let usual = ALL.iter().find(|(known, ..)| *known == id);
            insert(
                &mut columns,
                id,
                usual.map_or(0., |(_, _, _, width, _)| *width),
            );
        }
        self.save_columns(columns, cx);
    }
}

/// Puts a column back where it is among the usual ones.
fn insert(columns: &mut Vec<SavedColumn>, id: &str, width: f32) {
    let place = |id: &str| ALL.iter().position(|(known, ..)| *known == id);
    let at = columns
        .iter()
        .position(|other| place(&other.id) > place(id));
    let column = SavedColumn {
        id: id.into(),
        width,
    };
    columns.insert(at.unwrap_or(columns.len()), column);
}

/// Gives a cell its place in the row.
pub(crate) fn place<E: gpui::Styled>(element: E, column: &ColumnLayout) -> E {
    element.w(column.width).flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(columns: &[(&str, f32)]) -> Vec<SavedColumn> {
        let column = |(id, width): &(&str, f32)| SavedColumn {
            id: (*id).into(),
            width: *width,
        };
        columns.iter().map(column).collect()
    }

    fn widths(saved: &[SavedColumn], scale: f32, room: f32) -> Vec<(&'static str, f32)> {
        widths_of(saved, false, scale, room)
    }

    fn widths_of(
        saved: &[SavedColumn],
        results: bool,
        scale: f32,
        room: f32,
    ) -> Vec<(&'static str, f32)> {
        let (columns, _) = columns_for(saved, results, scale, px(room));
        let shown = lay_out(&columns, px(room));
        let width = |column: &ColumnLayout| (column.id, column.width.into());
        shown.iter().map(width).collect()
    }

    #[test]
    fn the_type_makes_room_for_the_name_and_the_size() {
        let usual = [
            ("name", 568.),
            ("modified", 156.),
            ("type", 184.),
            ("size", 92.),
        ];
        assert_eq!(widths(&[], 1., 1000.), usual);
        let narrower = [
            ("name", 200.),
            ("modified", 156.),
            ("type", 102.),
            ("size", 92.),
        ];
        assert_eq!(widths(&[], 1., 550.), narrower);
        let beside_a_preview = [("name", 278.), ("modified", 156.), ("size", 92.)];
        assert_eq!(widths(&[], 1., 526.), beside_a_preview);
        // Less than this is scrolled sideways.
        let least = [("name", 160.), ("modified", 156.), ("size", 92.)];
        assert_eq!(widths(&[], 1., 300.), least);
    }

    #[test]
    fn the_usual_widths_grow_with_the_text() {
        let larger = [
            ("name", 352.),
            ("modified", 234.),
            ("type", 276.),
            ("size", 138.),
        ];
        assert_eq!(widths(&[], 1.5, 1000.), larger);
    }

    #[test]
    fn widths_that_somebody_set_stay() {
        let own = saved(&[
            ("name", 300.),
            ("size", 80.),
            ("modified", 100.),
            ("type", 120.),
        ]);
        let expected = [
            ("name", 300.),
            ("size", 80.),
            ("modified", 100.),
            ("type", 120.),
        ];
        assert_eq!(widths(&own, 1., 400.), expected);
        assert_eq!(widths(&own, 1., 2000.), expected);
        // The type was left out when the others were set. It comes back with the room.
        let own = saved(&[
            ("name", 300.),
            ("modified", 100.),
            ("type", 0.),
            ("size", 80.),
        ]);
        assert_eq!(widths(&own, 1., 500.).len(), 3);
        assert_eq!(widths(&own, 1., 700.)[2], ("type", 184.));
    }

    #[test]
    fn results_have_their_folder_after_the_name() {
        let usual = [
            ("name", 348.),
            ("folder", 220.),
            ("modified", 156.),
            ("type", 184.),
            ("size", 92.),
        ];
        assert_eq!(widths_of(&[], true, 1., 1000.), usual);
        let own = saved(&[("name", 300.), ("folder", 90.), ("size", 80.)]);
        let shown = widths_of(&own, true, 1., 1000.);
        assert_eq!(shown, [("name", 300.), ("folder", 90.), ("size", 80.)]);
        let shown = widths(&own, 1., 1000.);
        assert_eq!(shown, [("name", 300.), ("size", 80.)], "not in a folder");
    }

    #[test]
    fn a_damaged_file_does_no_harm() {
        let odd = saved(&[
            ("size", -5.),
            ("size", 70.),
            ("nothing", 100.),
            ("modified", 1.0e30),
            ("name", f32::NAN),
        ]);
        let shown = widths(&odd, 1., 800.);
        assert_eq!(shown, [("name", 160.), ("size", 92.), ("modified", 4000.)]);
    }

    #[test]
    fn a_column_goes_back_to_its_place() {
        let mut columns = saved(&[("name", 0.), ("modified", 100.), ("size", 80.)]);
        insert(&mut columns, TYPE, 0.);
        assert_eq!(columns[2].id, TYPE);
        let mut columns = saved(&[("name", 0.)]);
        insert(&mut columns, "size", 92.);
        assert_eq!(columns[1].id, "size");
    }
}
