//! The columns of Details, and the row of headers above them.
//!
//! [`header`] is a stand-in that sorts. The full control, with resizing, reordering and its own menu, replaces the
//! inside of that one function.

use bex_core::dir::SortBy;
use bex_settings::Column;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Icon, IconName, Label, TypeExt as _, metrics,
};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};

use crate::tab::FilesTab;

/// Space before the rows and the headers: the margin of a row.
pub(crate) const ROW_MARGIN: Pixels = metrics::SPACE_XS;
/// The narrowest the name gets.
const NAME_MIN: Pixels = px(160.);
/// The narrowest any other column gets.
const COLUMN_MIN: Pixels = px(48.);

/// A column of Details as it is shown.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnLayout {
    /// `name`, `modified`, `type` or `size`: as in the automation ids and in the saved view.
    pub id: &'static str,
    /// The header's text.
    pub name: SharedString,
    /// What a click on the header sorts by.
    pub sort_by: SortBy,
    /// `None`: it takes the room that the others leave.
    pub width: Option<Pixels>,
    /// Numbers stand at the right.
    pub right: bool,
}

/// Every column there is, with the width it starts with.
const ALL: [(&str, &str, SortBy, f32, bool); 3] = [
    ("modified", "Date modified", SortBy::Modified, 156., false),
    ("type", "Type", SortBy::Type, 184., false),
    ("size", "Size", SortBy::Size, 92., true),
];

impl FilesTab {
    /// The columns of the current folder, from the left. The name is always first.
    pub fn columns(&self) -> Vec<ColumnLayout> {
        let saved = self
            .listing
            .as_ref()
            .map(|listing| listing.view.columns.as_slice())
            .unwrap_or_default();
        let column = |(id, name, sort_by, width, right): &(
            &'static str,
            &'static str,
            SortBy,
            f32,
            bool,
        )| ColumnLayout {
            id,
            name: SharedString::from(*name),
            sort_by: *sort_by,
            width: Some(px(*width)),
            right: *right,
        };
        let mut columns = vec![ColumnLayout {
            id: "name",
            name: "Name".into(),
            sort_by: SortBy::Name,
            width: None,
            right: false,
        }];
        if saved.is_empty() {
            columns.extend(ALL.iter().map(column));
        } else {
            columns.extend(saved.iter().filter_map(|saved| {
                let known = ALL.iter().find(|(id, ..)| *id == saved.id)?;
                let mut column = column(known);
                column.width = Some(px(saved.width).max(COLUMN_MIN));
                Some(column)
            }));
        }
        if let Some(results) = self.shown().filter(|listing| listing.tally.is_some()) {
            crate::search::add_folder_column(&results.view, &mut columns);
        }
        columns
    }

    /// Sets the width of a column other than the name, and remembers it for the folder.
    pub fn set_column_width(&mut self, id: &str, width: Pixels, cx: &mut Context<Self>) {
        let mut view = self.view();
        view.columns = self
            .columns()
            .into_iter()
            .filter_map(|column| {
                let shown = if column.id == id {
                    width.max(COLUMN_MIN)
                } else {
                    column.width?
                };
                Some(Column {
                    id: column.id.into(),
                    width: shown.into(),
                })
            })
            .filter(|column| column.id != "name")
            .collect();
        self.set_view(view, cx);
    }
}

/// Gives a cell or a header its place in the row.
pub(crate) fn place<E: gpui::Styled>(element: E, column: &ColumnLayout) -> E {
    match column.width {
        None => element.flex_1().min_w(NAME_MIN),
        Some(width) => element.w(width).flex_none(),
    }
}

/// The headers, and the line below them.
pub(crate) fn header(
    tab: &FilesTab,
    columns: &[ColumnLayout],
    cx: &Context<FilesTab>,
) -> AnyElement {
    let theme = cx.theme();
    let colors = theme.colors;
    let sort = tab.view().sort;
    let last = columns.len().saturating_sub(1);
    div()
        .flex_none()
        .flex()
        // Beside the preview pane the columns can be wider than the list.
        .overflow_hidden()
        .h(theme.sizes.columnheader_height + metrics::STROKE_WIDTH)
        .pl(ROW_MARGIN)
        .pr(metrics::SCROLLBAR_LANE)
        .border_b_1()
        .border_color(colors.divider_stroke_color_default)
        .text_color(colors.text_fill_color_secondary)
        .children(columns.iter().enumerate().map(|(index, column)| {
            let sorted = sort.by == column.sort_by;
            let by = column.sort_by;
            let arrow = sorted.then(|| {
                let up = if sort.descending {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                };
                Icon::new(up).size(metrics::CHEVRON_SIZE)
            });
            let order = match (sorted, sort.descending) {
                (false, _) => "",
                (true, false) => "Sorted, ascending",
                (true, true) => "Sorted, descending",
            };
            place(div(), column)
                .control(
                    format!("files.header.{}", column.id),
                    Role::ColumnHeader,
                    column.name.clone(),
                )
                .aria_description(order)
                .keep_focus_on_click()
                .relative()
                .h_full()
                .flex()
                .items_center()
                .when(column.right, |cell| cell.justify_end())
                .gap(metrics::SPACE_XS)
                .px(metrics::SPACE_S)
                .type_list(&theme.fonts)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                .active(|style| style.bg(colors.subtle_fill_color_tertiary))
                .child(Label::new(column.name.clone()))
                .children(arrow)
                .on_click(cx.listener(move |tab, _, _, cx| tab.sort_by(by, cx)))
                .when(index < last, |cell| {
                    cell.child(
                        div()
                            .absolute()
                            .right_0()
                            .top(px(6.))
                            .bottom(px(6.))
                            .w(metrics::STROKE_WIDTH)
                            .bg(colors.divider_stroke_color_default),
                    )
                })
        }))
        .into_any_element()
}
