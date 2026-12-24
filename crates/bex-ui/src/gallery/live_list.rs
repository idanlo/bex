//! A list of half a million rows under a column header: resizing, sorting, moving columns, and the scroll bar at work.

use std::ops::Range;

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ListHorizontalSizingBehavior, ParentElement as _, Render, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{
    ActiveTheme as _, Column, ColumnHeader, ColumnHeaderEvent, ControlExt as _, Icon, IconName,
    Label, Scrollbar, Shorten, TypeExt as _, list_text_width, metrics,
};

const ROWS: usize = 500_000;

pub(super) struct LiveList {
    header: Entity<ColumnHeader>,
    rows: UniformListScrollHandle,
    descending: bool,
    /// What the header said last.
    said: String,
}

impl LiveList {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = UniformListScrollHandle::new();
        let base: ScrollHandle = rows.0.borrow().base_handle.clone();
        let header = cx.new(|cx| {
            let mut header = ColumnHeader::new(
                "gallery.live.header",
                vec![
                    Column::main("name", "Name"),
                    Column::new("modified", "Date modified", px(156.)).descending_first(),
                    Column::new("size", "Size", px(92.))
                        .right_aligned()
                        .descending_first(),
                ],
                cx,
            )
            .follow(&base);
            header.set_sort(Some(("name".into(), false)), cx);
            header
        });
        cx.observe(&header, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&header, window, |this, header, event, window, cx| {
            this.said = format!("{event:?}");
            match event {
                ColumnHeaderEvent::Sort { descending, .. } => this.descending = *descending,
                ColumnHeaderEvent::Fit { column } => {
                    let fonts = cx.theme().fonts.clone();
                    let widest = this.loaded().fold(px(0.), |widest, row| {
                        let text = text(row, column).into();
                        widest.max(list_text_width(&text, &fonts, window))
                    });
                    let icon = if column == "name" {
                        metrics::ICON_SIZE + metrics::SPACE_S
                    } else {
                        px(0.)
                    };
                    header.update(cx, |header, cx| {
                        header.fit(column, widest + icon, window, cx);
                    });
                }
                _ => {}
            }
            cx.notify();
        })
        .detach();
        Self {
            header,
            rows,
            descending: false,
            said: String::new(),
        }
    }

    /// The rows on the screen now.
    fn loaded(&self) -> impl Iterator<Item = usize> + use<> {
        let descending = self.descending;
        let handle = self.rows.0.borrow().base_handle.clone();
        let height = 28.;
        let first = (-f32::from(handle.offset().y) / height).max(0.) as usize;
        let count = (f32::from(handle.bounds().size.height) / height).ceil() as usize + 1;
        (first..(first + count).min(ROWS)).map(move |row| file(row, descending))
    }

    fn draw(&self, rows: Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let theme = cx.theme();
        let colors = theme.colors;
        let header = self.header.read(cx);
        rows.map(|row| {
            let file = file(row, self.descending);
            header
                .row()
                .control(
                    format!("gallery.live.row:{row}"),
                    Role::ListItem,
                    text(file, "name"),
                )
                .aria_position_in_set(row + 1)
                .aria_size_of_set(ROWS)
                .h(theme.sizes.row_height)
                .child(
                    header
                        .cells()
                        .rounded(metrics::CONTROL_CORNER_RADIUS)
                        .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                        .children(header.columns().iter().map(|column| {
                            let name = column.key == "name";
                            column
                                .cell()
                                .h_full()
                                .gap(metrics::SPACE_S)
                                .text_color(if name {
                                    colors.text_fill_color_primary
                                } else {
                                    colors.text_fill_color_secondary
                                })
                                .when(name, |cell| {
                                    cell.child(
                                        Icon::new(IconName::Folder)
                                            .color(colors.text_fill_color_secondary),
                                    )
                                })
                                .when(column.right_aligned, |cell| cell.tabular_digits())
                                .child(Label::new(text(file, &column.key)).shorten(if name {
                                    Shorten::Middle
                                } else {
                                    Shorten::End
                                }))
                        })),
                )
                .into_any_element()
        })
        .collect()
    }
}

fn file(row: usize, descending: bool) -> usize {
    if descending { ROWS - row } else { row + 1 }
}

fn text(file: usize, column: &str) -> String {
    match column {
        "modified" => format!(
            "{}/{}/2026 8:{:02} AM",
            file % 12 + 1,
            file % 28 + 1,
            file % 60
        ),
        "size" => format!("{} KB", file * 37 % 9_999 + 1),
        _ => format!("Quarterly report {file:06}.xlsx"),
    }
}

impl Render for LiveList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let this = cx.weak_entity();
        let width = self.header.read(cx).row_width();
        let base = self.rows.0.borrow().base_handle.clone();
        let wide = width + metrics::LIST_MARGIN_START + metrics::LIST_MARGIN_END
            > base.bounds().size.width;
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XS)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(px(280.))
                    .border_1()
                    .border_color(theme.colors.card_stroke_color_default)
                    .child(self.header.clone())
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(
                                uniform_list("gallery.live.rows", ROWS, {
                                    let list = cx.entity();
                                    move |rows, _: &mut Window, cx: &mut App| {
                                        list.update(cx, |list, cx| list.draw(rows, cx))
                                    }
                                })
                                .size_full()
                                // The last row ends above the bar.
                                .when(wide, |list| list.pb(metrics::SCROLLBAR_LANE))
                                .with_horizontal_sizing_behavior(
                                    ListHorizontalSizingBehavior::Unconstrained,
                                )
                                .track_scroll(&self.rows),
                            )
                            .child(
                                Scrollbar::horizontal("gallery.live.across", &base).shares_corner(),
                            )
                            .child(
                                Scrollbar::for_list("gallery.live.scrollbar", &self.rows)
                                    .shares_corner()
                                    .drag_label(move |cx| {
                                        let first = this.upgrade()?.read(cx).loaded().next()?;
                                        Some(format!("Row {first}").into())
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .type_list(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(format!("Rows need {width:?}. {}", self.said)),
            )
    }
}
