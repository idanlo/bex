//! Sheets and CSV files. Only the cells on the screen are drawn. The head row stays, and so do the numbers of the rows.

use std::{ops::Range, sync::Arc};

use bex_preview::{
    FileKind,
    model::{Sheet, TableDoc, TableRow},
};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, LIST, Label, ScrollPane, Scrollbar, TypeExt as _, metrics,
};
use gpui::{
    AnyElement, Bounds, ContentMask, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, ScrollEvent, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, TextAlign, TextRun, Window, canvas, div, fill,
    point, prelude::FluentBuilder as _, px, size,
};

use super::{Stage, kind_of, scroll::Rows};
use crate::{previews::Previews, words};

const CELL_PADDING: Pixels = px(8.);
/// A letter of 12 px Segoe UI is this wide on average. The engine counts letters.
const LETTER: f32 = 6.4;
const WIDEST: Pixels = px(320.);
const NARROWEST: Pixels = px(48.);

#[derive(Default)]
pub(super) struct TableView {
    pub rows: Rows,
    sheet: usize,
    /// The last rows that were there, so that the grid does not go blank while others are read.
    kept: Option<(usize, Range<u64>, Arc<[TableRow]>)>,
}

/// A, B, ... Z, AA: what Excel calls a column.
fn letters(mut column: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (column % 26) as u8);
        column /= 26;
        if column == 0 {
            break;
        }
        column -= 1;
    }
    name.iter().rev().map(|letter| *letter as char).collect()
}

/// Where each column starts, and at the end where the last one ends.
fn lefts(sheet: &Sheet, scale: f32) -> Vec<Pixels> {
    let mut left = px(0.);
    let mut lefts = Vec::with_capacity(sheet.columns as usize + 1);
    for column in 0..sheet.columns as usize {
        lefts.push(left);
        let letters = sheet.widths.get(column).copied().unwrap_or(8);
        let wide = px(f32::from(letters) * LETTER * scale) + CELL_PADDING * 2.;
        left += wide.clamp(NARROWEST * scale, WIDEST * scale).round();
    }
    lefts.push(left);
    lefts
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn TableDoc>,
    _: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let sheets = doc.sheets();
    let at = stage.table.sheet.min(sheets.len().saturating_sub(1));
    let Some(sheet) = sheets.get(at).cloned() else {
        return div().into_any_element();
    };
    let tabs = match sheets.len() {
        0 | 1 => None,
        _ => Some(sheet_tabs(stage, &sheets, at, cx).into_any_element()),
    };
    // The engine reads no more than so many rows, and the grid ends as if that were all.
    let first_only = sheet.capped.then(|| {
        let format = &Previews::environment(cx).services.format;
        let text = format!("First {} rows", format.number(sheet.rows));
        line_below(stage, "first_only", text.into(), cx)
    });
    let left_out =
        words::left_out(sheet.left_out).map(|text| line_below(stage, "left_out", text.into(), cx));
    let rows = Stage::in_room(cx, move |stage, room, _, cx| {
        grid(stage, doc, at, sheet, room, cx)
    });
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().child(rows))
        .children(first_only)
        .children(left_out)
        .children(tabs)
        .into_any_element()
}

/// The cells of one sheet, in a place as large as `room`.
fn grid(
    stage: &mut Stage,
    doc: Arc<dyn TableDoc>,
    at: usize,
    sheet: Sheet,
    room: Size<Pixels>,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    // The first row of a CSV file says what the columns are. In a workbook it can be anything, so there the letters and
    // the numbers that Excel shows stay in view.
    let kind = stage
        .previews
        .read(cx)
        .item()
        .map(|item| kind_of(&item.entry));
    let is_sheet = !matches!(kind, Some(FileKind::Csv | FileKind::Tsv));
    let zoom = stage.zoom_now(cx);
    let text_scale = theme.fonts.scale * zoom;
    let style = LIST.scaled(text_scale);
    let row_height = (px(24.) * text_scale).round();
    let skipped = u64::from(!is_sheet);
    let lefts = lefts(&sheet, text_scale);
    let numbers = if is_sheet {
        let digits = sheet.rows.max(1).ilog10() as f32 + 1.;
        (px(digits.max(2.) * 7. * text_scale) + CELL_PADDING * 2.).round()
    } else {
        px(0.)
    };
    let wide = numbers + lefts.last().copied().unwrap_or_default();

    let view = &mut stage.table;
    view.rows.height = row_height;
    view.rows.count = sheet.rows.saturating_sub(skipped);
    view.rows.view = (ScrollPane::view(room, wide).height - row_height).max(px(0.));
    let top = view.rows.top();
    let many = view.rows.rows_visible();
    let first = top.floor() as u64 + skipped;
    let visible = first..(first + many.ceil() as u64 + 1).min(sheet.rows);
    if stage.leads(cx) {
        stage.previews.update(cx, |previews, _| {
            if let Some(session) = previews.session() {
                session.show_rows(at, visible.clone());
            }
        });
    }
    if let Some(rows) = doc.rows(at, visible.clone()) {
        stage.table.kept = Some((at, visible.clone(), rows));
    }
    let head = (!is_sheet)
        .then(|| doc.rows(at, 0..1))
        .flatten()
        .and_then(|rows| rows.first().cloned());
    let rows = stage.table.kept.clone().filter(|(of, ..)| *of == at);
    let handle = stage.table.rows.handle.clone();
    let offset = handle.offset().x;
    let colors = theme.colors;
    let font = theme.fonts.small.clone();
    let strong = {
        let mut font = font.clone();
        font.weight = gpui::FontWeight::SEMIBOLD;
        font
    };
    let rtl_columns = lefts.clone();
    let cells = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let left_edge = bounds.left() + numbers;
            let top_edge = bounds.top() + row_height;
            let columns = {
                let from = rtl_columns
                    .partition_point(|left| *left + offset <= px(0.))
                    .saturating_sub(1);
                let to = rtl_columns
                    .partition_point(|left| *left + offset < bounds.size.width - numbers);
                from..to.min(rtl_columns.len().saturating_sub(1))
            };
            let write = |text: &str,
                         cell: Bounds<Pixels>,
                         right: bool,
                         bold: bool,
                         dim: bool,
                         window: &mut Window,
                         cx: &mut gpui::App| {
                // A cell is one line here. What does not fit is cut off at the cell's edge.
                let text: SharedString = match text.find(['\n', '\r']) {
                    Some(_) => text.replace(['\n', '\r'], " ").into(),
                    None => text.to_owned().into(),
                };
                if text.is_empty() {
                    return;
                }
                let run = TextRun {
                    len: text.len(),
                    font: if bold { strong.clone() } else { font.clone() },
                    color: if dim {
                        colors.text_fill_color_secondary
                    } else {
                        colors.text_fill_color_primary
                    },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(text, style.size, &[run], None);
                let space = cell.size.width - CELL_PADDING * 2.;
                let shift = if right {
                    (space - line.width()).max(px(0.))
                } else {
                    px(0.)
                };
                let at = point(
                    cell.left() + CELL_PADDING + shift,
                    cell.top() + (cell.size.height - style.line_height) / 2.,
                );
                let at = window.pixel_snap_point(at);
                window.with_content_mask(Some(ContentMask { bounds: cell }), |window| {
                    line.paint(at, style.line_height, TextAlign::Left, None, window, cx)
                        .ok();
                });
            };
            let line = |bounds: Bounds<Pixels>, window: &mut Window| {
                window.paint_quad(fill(
                    window.pixel_snap_bounds(bounds),
                    colors.divider_stroke_color_default,
                ));
            };
            let row_bounds = |number: u64| {
                let y = ((number - skipped) as f64 - top) * f64::from(row_height.as_f32());
                Bounds::new(
                    point(bounds.left(), top_edge + px(y as f32)),
                    size(bounds.size.width, row_height),
                )
            };
            let body = Bounds::from_corners(point(left_edge, top_edge), bounds.bottom_right());
            window.with_content_mask(Some(ContentMask { bounds: body }), |window| {
                if let Some((_, range, rows)) = &rows {
                    for (number, row) in range.clone().zip(rows.iter()) {
                        let at = row_bounds(number);
                        for column in columns.clone() {
                            let Some(cell) = row.get(column) else { break };
                            let place = Bounds::new(
                                point(left_edge + offset + rtl_columns[column], at.top()),
                                size(rtl_columns[column + 1] - rtl_columns[column], row_height),
                            );
                            write(&cell.text, place, cell.numeric, false, false, window, cx);
                        }
                    }
                }
                let last = rows.as_ref().map_or(first, |(_, range, _)| range.end);
                for number in first..last {
                    let at = row_bounds(number);
                    line(
                        Bounds::new(
                            point(body.left(), at.bottom() - px(1.)),
                            size(body.size.width, px(1.)),
                        ),
                        window,
                    );
                }
                for column in columns.clone() {
                    let x = left_edge + offset + rtl_columns[column + 1] - px(1.);
                    line(
                        Bounds::new(point(x, body.top()), size(px(1.), body.size.height)),
                        window,
                    );
                }
            });
            if is_sheet {
                let side = Bounds::from_corners(
                    point(bounds.left(), top_edge),
                    point(left_edge, bounds.bottom()),
                );
                window.with_content_mask(Some(ContentMask { bounds: side }), |window| {
                    window.paint_quad(fill(side, colors.subtle_fill_color_secondary));
                    let last = rows.as_ref().map_or(first, |(_, range, _)| range.end);
                    for number in first..last {
                        let at = row_bounds(number);
                        let cell = Bounds::new(at.origin, size(numbers, row_height));
                        write(
                            &(number + 1).to_string(),
                            cell,
                            true,
                            false,
                            true,
                            window,
                            cx,
                        );
                    }
                });
            }
            let header = Bounds::new(bounds.origin, size(bounds.size.width, row_height));
            window.paint_quad(fill(header, colors.subtle_fill_color_secondary));
            line(
                Bounds::new(
                    point(header.left(), header.bottom() - px(1.)),
                    size(header.size.width, px(1.)),
                ),
                window,
            );
            let names = Bounds::from_corners(point(left_edge, bounds.top()), header.bottom_right());
            window.with_content_mask(Some(ContentMask { bounds: names }), |window| {
                for column in columns.clone() {
                    let place = Bounds::new(
                        point(left_edge + offset + rtl_columns[column], bounds.top()),
                        size(rtl_columns[column + 1] - rtl_columns[column], row_height),
                    );
                    match (is_sheet, &head) {
                        (true, _) => write(&letters(column), place, false, false, true, window, cx),
                        (false, Some(head)) => {
                            let name = head.get(column).map_or("", |cell| cell.text.as_ref());
                            write(name, place, false, true, false, window, cx);
                        }
                        _ => {}
                    }
                }
            });
        },
    )
    .absolute()
    .inset_0();

    let space = stage.table.rows.space();
    let content = div()
        .relative()
        .size_full()
        .child(cells)
        .child(
            div()
                .id("table")
                .absolute()
                .inset_0()
                .top(row_height)
                .overflow_scroll()
                .track_scroll(&handle)
                .child(div().w(wide).h(space)),
        )
        .child(
            div()
                .id("table-wheel")
                .absolute()
                .inset_0()
                .on_scroll(cx.listener(wheel)),
        );
    ScrollPane::new(content, Scrollbar::vertical(stage.id("scroll"), &handle))
        .across(
            Scrollbar::horizontal(stage.id("scroll_across"), &handle),
            wide,
        )
        .into_any_element()
}

/// Says what somebody would miss who takes the grid for the whole sheet.
fn line_below(
    stage: &Stage,
    id: &str,
    text: SharedString,
    cx: &Context<Stage>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .flex_none()
        .h(px(24.))
        .px(CELL_PADDING)
        .flex()
        .items_center()
        .border_t_1()
        .border_color(theme.colors.divider_stroke_color_default)
        .type_list(&theme.fonts)
        .text_color(theme.colors.text_fill_color_secondary)
        .child(text.clone())
        .control(stage.id(id), Role::Label, text)
}

fn sheet_tabs(
    stage: &Stage,
    sheets: &Arc<[Sheet]>,
    current: usize,
    cx: &mut Context<Stage>,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id("sheets")
        .role(Role::TabList)
        .flex_none()
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .overflow_x_scroll()
        .border_t_1()
        .border_color(theme.colors.divider_stroke_color_default)
        .type_list(&theme.fonts)
        .children(sheets.iter().enumerate().map(|(at, sheet)| {
            let on = at == current;
            div()
                .flex_none()
                .h(px(24.))
                .px(px(8.))
                .max_w(px(160.))
                .flex()
                .items_center()
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .text_color(if on {
                    theme.colors.text_fill_color_primary
                } else {
                    theme.colors.text_fill_color_secondary
                })
                .when(on, |tab| tab.bg(theme.colors.subtle_fill_color_secondary))
                .hover(|style| style.bg(theme.colors.subtle_fill_color_secondary))
                .child(Label::new(sheet.name.to_string()))
                .control(
                    stage.id(&format!("sheet:{at}")),
                    Role::Tab,
                    sheet.name.to_string(),
                )
                .aria_selected(on)
                .on_click(cx.listener(move |stage, _, _, cx| {
                    stage.table = TableView {
                        sheet: at,
                        ..TableView::default()
                    };
                    cx.notify();
                }))
        }))
}

/// See the same function for text.
fn wheel(stage: &mut Stage, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Stage>) {
    if stage.table.rows.is_squeezed() && !event.modifiers.modified() {
        let rows = &mut stage.table.rows;
        let view = rows.handle.bounds().size;
        let distance = event.delta.pixel_delta(window.line_height(), view).y;
        let distance = distance / rows.height.max(px(1.));
        rows.scroll_by(f64::from(-distance));
        cx.stop_propagation();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_named_as_in_excel() {
        let names: Vec<_> = [0, 25, 26, 51, 52, 701, 702, 16_383].map(letters).into();
        assert_eq!(names, ["A", "Z", "AA", "AZ", "BA", "ZZ", "AAA", "XFD"]);
    }
}
