//! Sheets and CSV files. Only the cells on the screen are drawn. The head row stays, and so do the numbers of the rows.

use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{Arc, Weak},
};

use bex_preview::{
    FileKind,
    model::{Sheet, TableDoc, TableRow},
    text::is_rtl,
};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, LIST, Label, ScrollPane, Scrollbar, Splitter, TypeExt as _,
    list_text_width, metrics,
};
use gpui::{
    AnyElement, Bounds, ContentMask, Context, Font, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, ScrollEvent, ShapedLine, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, TextAlign, TextRun, TruncateFrom, Window, canvas,
    div, fill, point, prelude::FluentBuilder as _, px, size,
};

use super::{Stage, kind_of};
use crate::{previews::Previews, words};

const CELL_PADDING: Pixels = px(8.);
/// Somebody has scrolled if the view is so many rows from where it was put.
const SCROLLED: f64 = 0.01;
/// What is written in a cell can go on over the padding at its end, up to this far from the line.
const END: Pixels = px(2.);
/// A letter of 12 px Segoe UI is this wide on average. The engine counts letters.
const LETTER: f32 = 6.4;
/// The end of a text that is cut.
const DOTS: &str = "…";
/// Wider only if there is room that no other column needs.
const WIDEST: Pixels = px(320.);
const NARROWEST: Pixels = px(48.);
/// The letters of a column that nothing is known of.
const USUAL: u16 = 8;
/// The widths between which the line after a column can be dragged.
const DRAGGED: Range<Pixels> = px(16.)..px(4000.);

#[derive(Default)]
pub(super) struct TableView {
    pub rows: bex_ui::ScrollRows,
    sheet: usize,
    /// How much of a sheet that is saved right to left was out of sight sideways when it was drawn last.
    hidden: Option<Pixels>,
    /// The first row on the screen when End was pressed before the last row was known: the view stays at the end until it
    /// is, or until somebody scrolls up.
    to_end: Option<f64>,
    /// The table that was drawn last.
    doc: Option<Weak<dyn TableDoc>>,
    /// The row that is to be at the top as soon as it is known, and how near to it the view got. Gone when it is there or
    /// somebody scrolls.
    stays: Option<(f64, Option<f64>)>,
    /// The file was written, and this is the table from before.
    another_comes: bool,
    /// The last rows that were there, so that the grid does not go blank while others are read.
    kept: Option<(usize, Range<u64>, Arc<[TableRow]>)>,
    /// What each column needs, in letters, for the rows that have been on the screen and those that were read with them.
    letters: Vec<u16>,
    /// The columns whose width somebody chose, in pixels of a text of the usual size. `None`: as wide as its widest cell.
    chosen: BTreeMap<usize, Option<Pixels>>,
}

impl TableView {
    /// Makes the columns as wide as these rows need. They never get narrower again: a table whose columns follow every
    /// row on the screen would not stand still.
    fn grow(&mut self, letters: &[u16]) -> bool {
        // The columns that these rows have and those before did not were drawn as the usual one.
        let usual = if self.letters.is_empty() { 0 } else { USUAL };
        let mut grown = self.letters.len() < letters.len();
        if grown {
            self.letters.resize(letters.len(), usual);
        }
        for (has, needs) in self.letters.iter_mut().zip(letters) {
            grown |= *has < *needs;
            *has = (*has).max(*needs);
        }
        grown
    }

    /// Where each of the columns starts, and at the end where the last one ends. `digit`: how wide one is in the
    /// font that is there, which can be more than the engine counted on. `room`: how wide all columns together can be
    /// without a bar at the bottom.
    fn lefts(&self, columns: u32, scale: f32, digit: Pixels, room: Pixels) -> Vec<Pixels> {
        let mut widths = Vec::with_capacity(columns as usize);
        // The columns that are not as wide as they should be, with what is missing.
        let mut short = Vec::new();
        for column in 0..columns as usize {
            let letters = self.letters.get(column).copied().unwrap_or(USUAL);
            let text = px(LETTER * scale) * f32::from(letters) + CELL_PADDING * 2.;
            let number = digit * f32::from(letters) + CELL_PADDING + END + px(1.);
            let needs = text.round().max(number.ceil());
            widths.push(match self.chosen.get(&column) {
                Some(Some(chosen)) => (*chosen * scale).round(),
                Some(None) => needs.max(DRAGGED.start),
                None => {
                    let most = (WIDEST * scale).round();
                    if needs > most {
                        short.push((needs - most, column));
                    }
                    needs.clamp((NARROWEST * scale).round(), most)
                }
            });
        }
        // The one that lacks the least first: what it leaves is for the others.
        let mut free = room - widths.iter().copied().sum::<Pixels>();
        short.sort_by(|a, b| a.0.as_f32().total_cmp(&b.0.as_f32()));
        for (at, (lacks, column)) in short.iter().enumerate() {
            let gets = (free / (short.len() - at) as f32).floor().min(*lacks);
            if gets <= px(0.) {
                break;
            }
            widths[*column] += gets;
            free -= gets;
        }
        let mut left = px(0.);
        let mut lefts = vec![left];
        lefts.extend(widths.into_iter().map(|width| {
            left += width;
            left
        }));
        lefts
    }

    /// The columns got wider, and the first one whose start is on the screen stays where it is. `view`: how much of the
    /// columns can be seen. `hidden`: how much of a mirrored sheet was and is out of sight.
    fn stay(
        &mut self,
        before: &[Pixels],
        now: &[Pixels],
        view: Pixels,
        hidden: Option<[Pixels; 2]>,
    ) {
        let scrolled = match hidden {
            Some([before, _]) => self.scrolled_left(before),
            None => -self.rows.handle.offset().x,
        };
        let next = before.partition_point(|left| *left < scrolled);
        let column = match before.get(next) {
            Some(left) if *left < scrolled + view => next,
            // One column is all that can be seen.
            _ => next.saturating_sub(1),
        };
        let start = |lefts: &[Pixels]| lefts.get(column).copied().unwrap_or_default();
        let scrolled = scrolled + start(now) - start(before);
        let x = match hidden {
            Some([_, hidden]) => {
                self.hidden = Some(hidden);
                scrolled - hidden
            }
            None => -scrolled,
        };
        let handle = &self.rows.handle;
        if handle.offset().x != x {
            handle.set_offset(point(x, handle.offset().y));
        }
    }

    /// Home and End.
    pub fn go_to_end(&mut self, end: bool) {
        self.rows.scroll_to(if end { f64::MAX } else { 0. });
        self.to_end = end.then(|| self.rows.top());
    }

    /// The first row on the screen of a CSV file, its head counted too.
    pub fn row_at_top(&mut self) -> f64 {
        match self.not_there_yet().unwrap_or_else(|| self.rows.top()) {
            0. => 0.,
            top => top + 1.,
        }
    }

    /// Goes to such a row as soon as it is there.
    pub fn go_to_row(&mut self, row: f64) {
        self.to_end = None;
        self.stays = Some(((row - 1.).max(0.), None));
    }

    /// The file was written, and is read again.
    pub fn expects_another(&mut self) {
        self.another_comes = true;
    }

    /// Takes the table to draw. If the file was read again, its rows are found anew, and what is at the top stays there.
    fn take(&mut self, doc: &Arc<dyn TableDoc>) {
        let new = Arc::downgrade(doc);
        let before = self.doc.as_ref();
        if before.is_some_and(|before| before.ptr_eq(&new)) {
            return;
        }
        if self.doc.replace(new).is_some() {
            let row = self.not_there_yet().unwrap_or_else(|| self.rows.top());
            self.stays = Some((row, None));
        }
        self.another_comes = false;
    }

    /// The row to go to, if nobody has scrolled away meanwhile.
    fn not_there_yet(&mut self) -> Option<f64> {
        let top = self.rows.top();
        let (row, reached) = self.stays?;
        reached
            .is_none_or(|reached| (reached - top).abs() < SCROLLED)
            .then_some(row)
    }

    /// Goes to the row that stays, or as near to it as there are rows.
    fn go_to_place(&mut self, complete: bool) {
        let Some(row) = self.not_there_yet() else {
            self.stays = None;
            return;
        };
        self.rows.scroll_to(row);
        let top = self.rows.top();
        let waits = !complete || self.another_comes;
        self.stays = (waits && row - top >= SCROLLED).then_some((row, Some(top)));
    }

    /// The first row on the screen. `complete`: no more rows will come.
    fn top(&mut self, complete: bool) -> f64 {
        self.go_to_place(complete);
        if self.to_end.is_some_and(|at| self.rows.top() < at - 1.) {
            self.to_end = None;
        }
        if self.to_end.is_some() {
            self.rows.scroll_to(f64::MAX);
            self.to_end = (!complete).then(|| self.rows.top());
        }
        self.rows.top()
    }

    /// How far a sheet that is saved right to left is scrolled away from its first column, which is at the right edge,
    /// with `hidden` of it out of sight. The handle counts from the left edge, so it is moved here for the sheet to stay
    /// where it is when the pane gets wider or more columns are found, and to start at the right.
    fn scrolled_left(&mut self, hidden: Pixels) -> Pixels {
        let handle = &self.rows.handle;
        let offset = handle.offset();
        let scrolled = self.hidden.map_or(px(0.), |before| before + offset.x);
        let scrolled = scrolled.clamp(px(0.), hidden);
        self.hidden = Some(hidden);
        if offset.x != scrolled - hidden {
            handle.set_offset(point(scrolled - hidden, offset.y));
        }
        scrolled
    }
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
        let text = words::first_rows(sheet.rows, format.as_ref());
        line_below(stage, "first_only", text, cx)
    });
    let left_out =
        words::left_out(sheet.left_out).map(|text| line_below(stage, "left_out", text.into(), cx));
    let rows = Stage::in_room(cx, move |stage, room, window, cx| {
        grid(stage, doc, at, sheet, room, window, cx)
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
    window: &Window,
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
    let digit = list_text_width(&"0".into(), &theme.fonts, window) * zoom;
    let numbers = if is_sheet {
        // As wide as the last row needs it, also before that row has been read: otherwise the sheet would move aside two or
        // three times meanwhile.
        let on_screen = match sheet.complete {
            true => 0,
            false => (stage.table.rows.top() + stage.table.rows.rows_visible()).ceil() as u64 + 1,
        };
        let highest = sheet.highest.max(on_screen.min(sheet.rows));
        let digits = highest.max(1).ilog10() as f32 + 1.;
        (px(digits.max(2.) * 7. * text_scale) + CELL_PADDING * 2.).round()
    } else {
        px(0.)
    };
    let count = sheet.rows.saturating_sub(skipped);
    // Excel's "Sheet Right-to-Left": the numbers of the rows are at the right, and the columns go on to the left.
    let mirrored = is_sheet && sheet.right_to_left;
    // The scroll bar lies over the right edge, where such a sheet has its numbers.
    let fits = count as f32 * row_height <= room.height - row_height - metrics::SCROLLBAR_LANE;
    let lane = match fits {
        true => px(0.),
        false => metrics::SCROLLBAR_LANE,
    };
    let free = room.width - numbers - lane;
    let wide = |lefts: &[Pixels]| {
        let columns = numbers + lefts.last().copied().unwrap_or_default();
        // The end of the last column comes out from under the bar, where the columns are scrolled anyway.
        match mirrored || columns > room.width {
            true => columns + lane,
            false => columns,
        }
    };
    let hidden = |lefts: &[Pixels]| (wide(lefts) - room.width).max(px(0.));

    let view = &mut stage.table;
    view.take(&doc);
    view.rows.height = row_height;
    view.rows.count = count;
    view.grow(&sheet.widths);
    let mut lefts = view.lefts(sheet.columns, text_scale, digit, free);
    let mut at_end = false;
    let (top, visible) = loop {
        let height = ScrollPane::view(room, wide(&lefts)).height;
        view.rows.view = (height - row_height).max(px(0.));
        let mut top = view.top(sheet.complete);
        if at_end {
            // The columns got so wide that there is a bar at the bottom now.
            view.rows.scroll_to(f64::MAX);
            top = view.rows.top();
            if let Some((_, reached)) = &mut view.stays {
                *reached = Some(top);
            }
        }
        let first = top.floor() as u64 + skipped;
        let last = first + view.rows.rows_visible().ceil() as u64 + 1;
        let visible = first..last.min(sheet.rows);
        // Wider cells come into view, and those that were read with them follow. The columns get wider before the first
        // of them is drawn.
        let needs = doc.widths(at, visible.clone());
        if !needs.is_some_and(|needs| view.grow(&needs)) {
            break (top, visible);
        }
        at_end = view.rows.is_at_end();
        let now = view.lefts(sheet.columns, text_scale, digit, free);
        let hidden = mirrored.then(|| [hidden(&lefts), hidden(&now)]);
        view.stay(&lefts, &now, room.width - lane - numbers, hidden);
        lefts = now;
    };
    let first = visible.start;
    let wide = wide(&lefts);
    if stage.leads(cx) {
        let to_end = stage.table.to_end.is_some();
        let goes_on = stage.previews.update(cx, |previews, _| {
            let session = previews.session()?;
            if to_end {
                return Some(session.show_last_row(at, visible.clone()));
            }
            session.show_rows(at, visible.clone());
            None
        });
        if goes_on == Some(false) {
            stage.table.to_end = None;
        }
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
    // How far the first column is from its place next to the numbers.
    let offset = match mirrored {
        true => -stage.table.scrolled_left((wide - room.width).max(px(0.))),
        false => handle.offset().x,
    };
    let dividers = dividers(
        stage,
        &lefts,
        |x| match mirrored {
            true => room.width - lane - numbers - x - offset,
            false => numbers + x + offset,
        },
        match mirrored {
            true => px(0.)..room.width - lane - numbers,
            false => numbers..room.width,
        },
        mirrored,
        text_scale,
        row_height,
        |column| {
            let head = head.as_ref().and_then(|head| head.get(column));
            match head.filter(|_| !is_sheet) {
                Some(cell) => format!("Resize {}", cell.text),
                None => format!("Resize column {}", letters(column)),
            }
        },
        cx,
    );
    let theme = cx.theme();
    let colors = theme.colors;
    let font = theme.fonts.small.clone();
    let strong = {
        let mut font = font.clone();
        font.weight = gpui::FontWeight::SEMIBOLD;
        font
    };
    let cells = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            // The columns are between these.
            let (left_edge, right_edge) = match mirrored {
                true => (bounds.left(), bounds.right() - lane - numbers),
                false => (bounds.left() + numbers, bounds.right()),
            };
            let top_edge = bounds.top() + row_height;
            let columns = {
                let from = lefts
                    .partition_point(|left| *left + offset <= px(0.))
                    .saturating_sub(1);
                let to = lefts.partition_point(|left| *left + offset < right_edge - left_edge);
                from..to.min(lefts.len().saturating_sub(1))
            };
            let cell_at = |column: usize, top: Pixels| {
                let (from, to) = (lefts[column] + offset, lefts[column + 1] + offset);
                let left = match mirrored {
                    true => right_edge - to,
                    false => left_edge + from,
                };
                Bounds::new(point(left, top), size(to - from, row_height))
            };
            let write = |text: &str,
                         cell: Bounds<Pixels>,
                         numeric: bool,
                         bold: bool,
                         dim: bool,
                         window: &mut Window,
                         cx: &mut gpui::App| {
                // A cell is one line here.
                let text: SharedString = match text.find(['\n', '\r']) {
                    Some(_) => text.replace(['\n', '\r'], " ").into(),
                    None => text.to_owned().into(),
                };
                if text.is_empty() {
                    return;
                }
                let cut_at_left = mirrored && is_rtl(&text);
                let font = if bold { &strong } else { &font };
                let color = match dim {
                    true => colors.text_fill_color_secondary,
                    false => colors.text_fill_color_primary,
                };
                let most = cell.size.width - CELL_PADDING - END;
                let line = whole_or_marked(text, numeric, most, font, style.size, color, window);
                let space = cell.size.width - CELL_PADDING * 2.;
                // In a sheet from right to left all texts are at the right, as in Excel, and the start of one that is
                // cut off is what has to be seen.
                let shift = match space - line.width() {
                    room if room < px(0.) && !cut_at_left => px(0.),
                    room if numeric || mirrored => room,
                    _ => px(0.),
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
            let body = Bounds::from_corners(
                point(left_edge, top_edge),
                point(right_edge, bounds.bottom()),
            );
            window.with_content_mask(Some(ContentMask { bounds: body }), |window| {
                if let Some((_, range, rows)) = &rows {
                    for (number, row) in range.clone().zip(rows.iter()) {
                        let at = row_bounds(number);
                        for column in columns.clone() {
                            let Some(cell) = row.get(column) else { break };
                            let mut place = cell_at(column, at.top());
                            if cell.numeric {
                                // Where the edge of the view goes through the column it would cut digits off too. The
                                // number stands in what can be seen of its cell, whole or as `#`.
                                let (from, to) = (place.left(), place.right());
                                place.origin.x = from.max(left_edge);
                                place.size.width = to.min(right_edge) - place.origin.x;
                            }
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
                    let place = cell_at(column, body.top());
                    let x = match mirrored {
                        true => place.left(),
                        false => place.right() - px(1.),
                    };
                    line(
                        Bounds::new(point(x, body.top()), size(px(1.), body.size.height)),
                        window,
                    );
                }
            });
            if is_sheet {
                let (from, to) = match mirrored {
                    true => (right_edge, bounds.right()),
                    false => (bounds.left(), left_edge),
                };
                let side = Bounds::from_corners(point(from, top_edge), point(to, bounds.bottom()));
                window.with_content_mask(Some(ContentMask { bounds: side }), |window| {
                    window.paint_quad(fill(side, colors.subtle_fill_color_secondary));
                    let last = rows.as_ref().map_or(first, |(_, range, _)| range.end);
                    for number in first..last {
                        let at = row_bounds(number);
                        let cell = Bounds::new(point(from, at.top()), size(numbers, row_height));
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
            let names = Bounds::from_corners(
                point(left_edge, bounds.top()),
                point(right_edge, header.bottom()),
            );
            window.with_content_mask(Some(ContentMask { bounds: names }), |window| {
                for column in columns.clone() {
                    let place = cell_at(column, bounds.top());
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
        )
        .children(dividers);
    ScrollPane::new(content, Scrollbar::vertical(stage.id("scroll"), &handle))
        .across(
            Scrollbar::horizontal(stage.id("scroll_across"), &handle),
            wide,
        )
        .into_any_element()
}

/// What is drawn for a cell with `most` room. A number is there whole or not at all: one that lost its last digits looks
/// like a smaller one, so there are only `#` as in Excel. Text ends with dots.
fn whole_or_marked(
    text: SharedString,
    numeric: bool,
    most: Pixels,
    font: &Font,
    font_size: Pixels,
    color: Hsla,
    window: &Window,
) -> ShapedLine {
    let shape = |text: SharedString| {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text, font_size, &[run], None)
    };
    let line = shape(text);
    if line.width() <= most {
        return line;
    }
    if numeric {
        let one = shape("#".into()).width().max(px(1.));
        return shape("#".repeat(((most / one) as usize).max(1)).into());
    }
    let mut wrapper = window.text_system().line_wrapper(font.clone(), font_size);
    // It measures letter by letter, which can be a part of a pixel less than the whole line.
    let cut = wrapper.truncation_range(&line.text, most - px(1.), DOTS, TruncateFrom::End);
    let Some(cut) = cut else { return line };
    let kept = &line.text[..cut.start];
    // The dots belong to the end of a Hebrew text, which is at its left.
    let last = kept
        .char_indices()
        .rfind(|(_, letter)| letter.is_alphabetic());
    let mark = match last {
        Some((at, _)) if is_rtl(&kept[at..]) => "\u{200F}",
        _ => "",
    };
    shape(format!("{kept}{DOTS}{mark}").into())
}

/// The lines between the columns, to drag in the row at the top. A double click makes the column before one as wide as its
/// widest cell.
#[expect(
    clippy::too_many_arguments,
    reason = "all of it is where the columns are"
)]
fn dividers(
    stage: &Stage,
    lefts: &[Pixels],
    place: impl Fn(Pixels) -> Pixels,
    between: Range<Pixels>,
    mirrored: bool,
    scale: f32,
    height: Pixels,
    name: impl Fn(usize) -> String,
    cx: &Context<Stage>,
) -> Vec<AnyElement> {
    let columns = lefts.windows(2).enumerate();
    columns
        .map(|(column, edges)| (column, edges[1] - edges[0], place(edges[1])))
        .filter(|(.., x)| (between.start..=between.end).contains(x))
        .map(|(column, width, x)| {
            let choose =
                move |width: Option<Pixels>, stage: &mut Stage, cx: &mut Context<Stage>| {
                    stage.table.chosen.insert(column, width);
                    cx.notify();
                };
            let (dragged, reset) = (cx.weak_entity(), cx.weak_entity());
            let splitter = Splitter::new(
                stage.id(&format!("column:{column}.resize")),
                name(column),
                width,
                DRAGGED.start * scale,
                DRAGGED.end * scale,
            )
            .on_resize(move |width, _, cx| {
                let width = Some(width / scale);
                dragged
                    .update(cx, |stage, cx| choose(width, stage, cx))
                    .ok();
            })
            .on_reset(move |_, cx| {
                reset.update(cx, |stage, cx| choose(None, stage, cx)).ok();
            });
            div()
                .absolute()
                .top_0()
                .h(height)
                .left(x - metrics::RESIZE_ZONE / 2.)
                .child(match mirrored {
                    true => splitter.pane_after(),
                    false => splitter,
                })
                .into_any_element()
        })
        .collect()
}

/// Says what somebody would miss who takes the grid for the whole sheet, or the source of a page for the page.
pub(super) fn line_below(
    stage: &Stage,
    id: &str,
    text: SharedString,
    cx: &Context<Stage>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .flex_none()
        // One row. More only for a sentence that the pane is too narrow for.
        .min_h(px(24.))
        .py(px(3.))
        .px(CELL_PADDING)
        .flex()
        .items_center()
        .border_t_1()
        .border_color(theme.colors.divider_stroke_color_default)
        .type_list(&theme.fonts)
        .text_color(theme.colors.text_fill_color_secondary)
        .child(div().min_w_0().child(text.clone()))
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
        if distance == px(0.) {
            // Sideways: that is for the columns.
            return;
        }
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

    #[test]
    fn end_waits_for_the_last_row() {
        let mut view = TableView::default();
        (view.rows.count, view.rows.height, view.rows.view) = (100, px(20.), px(200.));
        view.go_to_end(true);
        assert_eq!(view.top(false), 90.);
        view.rows.count = 5_000;
        assert_eq!(view.top(false), 4_990.);
        // Somebody scrolls up in between.
        view.rows.scroll_by(-3.);
        view.rows.count = 6_000;
        assert_eq!(view.top(false), 4_987.);
        view.go_to_end(true);
        view.rows.count = 7_000;
        assert_eq!(view.top(true), 6_990.);
        // It has been there.
        view.rows.count = 8_000;
        assert_eq!(view.top(true), 6_990.);
    }

    #[test]
    fn a_row_stays_while_the_file_is_read_again() {
        let mut view = TableView::default();
        (view.rows.count, view.rows.height, view.rows.view) = (900, px(20.), px(200.));
        view.go_to_row(601.);
        view.expects_another();
        assert_eq!((view.top(true), view.row_at_top()), (600., 601.));
        // The new one knows its first rows only.
        view.stays = Some((600., None));
        view.another_comes = false;
        view.rows.count = 256;
        assert_eq!(view.top(false), 246.);
        view.rows.count = 2_000;
        assert_eq!((view.top(false), view.stays), (600., None));
        // Somebody scrolls before it is there.
        view.go_to_row(5_001.);
        assert_eq!(view.top(false), 1_990.);
        view.rows.scroll_by(-5.);
        view.rows.count = 9_000;
        assert_eq!((view.top(false), view.stays), (1_985., None));
    }

    #[test]
    fn columns_grow_and_take_the_room_that_is_free() {
        let mut view = TableView::default();
        let digit = 6.5;
        let widths = |view: &TableView, room: f32| -> Vec<f32> {
            let lefts = view.lefts(3, 1., px(digit), px(room));
            lefts
                .windows(2)
                .map(|edges| (edges[1] - edges[0]).as_f32())
                .collect()
        };
        assert!(view.grow(&[3, 7]));
        // The third one was found later, and nothing is known of it.
        assert_eq!(widths(&view, 900.), [48., 61., 67.]);
        assert!(!view.grow(&[3, 7]) && !view.grow(&[1]));
        assert!(view.grow(&[1, 11, 4]));
        assert_eq!(widths(&view, 900.), [48., 86., 67.]);
        // A long text has 320 pixels, and more only where nobody else needs them.
        assert!(view.grow(&[0, 0, 100]));
        assert_eq!(widths(&view, 100.), [48., 86., 320.]);
        assert_eq!(widths(&view, 500.), [48., 86., 366.]);
        assert_eq!(widths(&view, 2000.), [48., 86., 661.]);
        // Two of them: the shorter one gets all it lacks, the other the rest.
        assert!(view.grow(&[0, 60, 0]));
        assert_eq!(widths(&view, 1000.), [48., 401., 551.]);
        // Somebody drags the lines. A double click shows everything.
        view.chosen.insert(1, Some(px(30.)));
        view.chosen.insert(2, None);
        assert_eq!(widths(&view, 100.), [48., 30., 661.]);
        assert!(view.grow(&[0, 90, 0]));
        assert_eq!(widths(&view, 100.), [48., 30., 661.]);
    }

    #[test]
    fn the_first_column_on_the_screen_stays_when_columns_grow() {
        let lefts = |lefts: [f32; 4]| lefts.map(px);
        let (before, now) = (lefts([0., 50., 100., 200.]), lefts([0., 80., 150., 290.]));
        let across = |view: &TableView| view.rows.handle.offset().x;
        // At the start nothing moves.
        let mut view = TableView::default();
        view.stay(&before, &now, px(100.), None);
        assert_eq!(across(&view), px(0.));
        // 40 pixels of the second column can be seen, and then comes the third.
        view.rows.handle.set_offset(point(px(-60.), px(-5.)));
        view.stay(&before, &now, px(100.), None);
        assert_eq!(view.rows.handle.offset(), point(px(-110.), px(-5.)));
        // Nothing but the second one, without its first 10 pixels.
        view.rows.handle.set_offset(point(px(-60.), px(0.)));
        view.stay(&before, &now, px(30.), None);
        assert_eq!(across(&view), px(-90.));
        // The same in a sheet from right to left, in a pane of 100 pixels.
        let mut view = TableView::default();
        assert_eq!(view.scrolled_left(px(100.)), px(0.));
        view.stay(&before, &now, px(100.), Some([px(100.), px(190.)]));
        assert_eq!(across(&view), px(-190.));
        assert_eq!(view.scrolled_left(px(190.)), px(0.));
        view.rows.handle.set_offset(point(px(-130.), px(0.)));
        let next = lefts([0., 80., 170., 310.]);
        view.stay(&now, &next, px(100.), Some([px(190.), px(210.)]));
        assert_eq!(view.scrolled_left(px(210.)), px(60.));
        view.rows.handle.set_offset(point(px(-110.), px(0.)));
        view.stay(&now, &next, px(100.), Some([px(210.), px(210.)]));
        assert_eq!(view.scrolled_left(px(210.)), px(120.));
    }

    #[gpui::test]
    fn a_number_is_whole_or_not_there(cx: &mut gpui::TestAppContext) {
        let mut cx = cx.add_empty_window();
        cx.update(|window, _| {
            let shown = |text: &str, numeric, most: Pixels| {
                let font = gpui::font("Segoe UI");
                let text = text.to_owned().into();
                let color = gpui::black();
                let line = whole_or_marked(text, numeric, most, &font, px(12.), color, window);
                (line.text.to_string(), line.width())
            };
            let all = px(10_000.);
            for text in ["12346078.00", "-1,234.50", "24/12/2026 10:15", "12.50%"] {
                let (whole, width) = shown(text, true, all);
                assert_eq!(whole, text);
                assert_eq!(shown(text, true, width).0, text);
                for less in 1..width.as_f32() as u32 {
                    let most = width - px(less as f32);
                    let (marked, width) = shown(text, true, most);
                    assert!(marked.bytes().all(|c| c == b'#'), "{marked}");
                    assert!(width <= most || marked == "#");
                }
            }
            let long = "Delivered to the back door";
            let (whole, width) = shown(long, false, all);
            assert_eq!(whole, long);
            let (cut, less) = shown(long, false, width / 2.);
            assert!(cut.ends_with(DOTS) && long.starts_with(cut.trim_end_matches(DOTS)));
            assert!(cut.len() > 8 && less <= width / 2.);
            // A Hebrew text loses its last letters, and the dots stand with them.
            let hebrew = "חברת ההובלות של הצפון";
            let (cut, _) = shown(hebrew, false, shown(hebrew, false, all).1 / 2.);
            assert!(
                cut.ends_with("…\u{200F}") && cut.starts_with("חברת"),
                "{cut}"
            );
        });
    }

    #[test]
    fn a_sheet_from_right_to_left_starts_at_the_right_and_stays_where_it_is() {
        let mut view = TableView::default();
        let across = |view: &TableView| view.rows.handle.offset().x;
        // It fits: nothing to scroll.
        assert_eq!(view.scrolled_left(px(0.)), px(0.));
        assert_eq!(across(&view), px(0.));
        // More columns were found, or the pane got narrower. The first column stays in sight.
        assert_eq!(view.scrolled_left(px(300.)), px(0.));
        assert_eq!(across(&view), px(-300.));
        // The bar is dragged to the left.
        view.rows.handle.set_offset(point(px(-100.), px(0.)));
        assert_eq!(view.scrolled_left(px(300.)), px(200.));
        assert_eq!(view.scrolled_left(px(500.)), px(200.));
        assert_eq!(across(&view), px(-300.));
        // Now less is hidden than it was scrolled by.
        assert_eq!(view.scrolled_left(px(50.)), px(50.));
        assert_eq!(across(&view), px(0.));
        // Another sheet starts at its first column.
        assert_eq!(TableView::default().scrolled_left(px(80.)), px(0.));
    }
}
