//! Word documents and Markdown: text that flows into the width there is.

use std::{
    borrow::Cow, cell::RefCell, cmp::Ordering, collections::HashMap, ops::Range, rc::Rc, sync::Arc,
};

use bex_preview::{
    Bitmap,
    model::{Align, Block, Marker, Rich, RunStyle},
};
use bex_ui::{ActiveTheme as _, Scrollbar, Theme, ThemeMode, metrics};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, ClipboardKind, Context, CursorStyle, Font, FontStyle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ListAlignment, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StrikethroughStyle, Styled as _, StyledText, TextLayout,
    TextRun, UnderlineStyle, Window, canvas, div, list, prelude::FluentBuilder as _, px,
};

use super::{Stage, mark, word_around};
use crate::previews::{Pic, Place};

/// Longer lines are hard to follow.
const WIDEST: Pixels = px(720.);

/// A place in the text: the block, which of the texts in it, and a byte of that.
type At = (usize, usize, usize);

/// A text of the last frame, for the mouse.
struct Drawn {
    block: usize,
    text: usize,
    bounds: Bounds<Pixels>,
    layout: TextLayout,
}

pub(super) struct BlocksView {
    pub list: ListState,
    blocks: Option<Arc<[Block]>>,
    /// Where the selection began and where it is now.
    selection: Option<(At, At)>,
    selecting: bool,
    drawn: Rc<RefCell<Vec<Drawn>>>,
    zoom: f32,
    /// The pictures in the text, by the address of their pixels, which are kept so that no other gets it.
    pictures: HashMap<usize, (Arc<Bitmap>, Pic)>,
}

impl Default for BlocksView {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            blocks: None,
            selection: None,
            selecting: false,
            drawn: Rc::default(),
            zoom: 1.,
            pictures: HashMap::new(),
        }
    }
}

impl BlocksView {
    pub fn reset(&mut self, cx: &mut App) {
        for (_, picture) in std::mem::take(&mut self.pictures).into_values() {
            cx.drop_image(picture.image, None);
        }
        *self = Self::default();
    }

    pub fn select_all(&mut self) {
        self.selection = Some(((0, 0, 0), (usize::MAX, 0, 0)));
    }

    pub fn has_selection(&self) -> bool {
        self.range().is_some()
    }

    fn range(&self) -> Option<(At, At)> {
        let (a, b) = self.selection?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    /// The letter at a point, or the nearest one to it.
    fn at(&self, position: Point<Pixels>) -> Option<At> {
        let away = |from: Pixels, to: Pixels, at: Pixels| (from - at).max(at - to).max(px(0.));
        let distance = |drawn: &&Drawn| {
            let bounds = drawn.bounds;
            let down = away(bounds.top(), bounds.bottom(), position.y);
            let across = away(bounds.left(), bounds.right(), position.x);
            (down, across)
        };
        let drawn = self.drawn.borrow();
        let nearest = drawn.iter().min_by(|a, b| {
            let (a, b) = (distance(a), distance(b));
            a.partial_cmp(&b).unwrap_or(Ordering::Equal)
        })?;
        let (Ok(byte) | Err(byte)) = nearest.layout.index_for_position(position);
        Some((nearest.block, nearest.text, byte))
    }
}

/// The selected part of a text of `len` bytes.
fn part_of(selection: (At, At), block: usize, text: usize, len: usize) -> Option<Range<usize>> {
    let (from, to) = selection;
    let start = match (block, text).cmp(&(from.0, from.1)) {
        Ordering::Less => return None,
        Ordering::Equal => from.2,
        Ordering::Greater => 0,
    };
    let end = match (block, text).cmp(&(to.0, to.1)) {
        Ordering::Greater => return None,
        Ordering::Equal => to.2,
        Ordering::Less => len,
    };
    let part = start.min(len)..end.min(len);
    (!part.is_empty()).then_some(part)
}

/// One text of a block as it is drawn, and what comes after it where it is copied.
struct Piece<'a> {
    text: Cow<'a, str>,
    after: &'static str,
}

/// The texts of a block, in the order in which [`Look`] draws them.
fn pieces<'a>(block: &'a Block, out: &mut Vec<Piece<'a>>) {
    let mut add = |text: Cow<'a, str>, after| out.push(Piece { text, after });
    match block {
        Block::Heading(_, rich) | Block::Paragraph(rich) | Block::ListItem { text: rich, .. } => {
            add(rich.text.as_str().into(), "\n");
        }
        Block::Code(_, code) => add(shown_code(code).into(), "\n"),
        Block::Table { rows, .. } => {
            for row in rows {
                for (at, cell) in row.iter().enumerate() {
                    let last = at + 1 == row.len();
                    add(cell.text.as_str().into(), if last { "\n" } else { "\t" });
                }
            }
        }
        Block::Quote(inside) => inside.iter().for_each(|block| pieces(block, out)),
        Block::InItem { block, .. } => pieces(block, out),
        _ => {}
    }
}

fn shown_code(code: &str) -> String {
    code.trim_end().replace('\t', "    ")
}

/// The text, until it is as long as `most`.
pub(super) fn text_of(blocks: &[Block], most: usize) -> String {
    let mut text = String::new();
    for block in blocks {
        let mut all = Vec::new();
        pieces(block, &mut all);
        for piece in all {
            if text.len() > most {
                return text;
            }
            text += &piece.text;
            text += piece.after;
        }
    }
    text
}

fn selected_text(blocks: &[Block], selection: (At, At)) -> String {
    let (from, to) = selection;
    let mut text = String::new();
    for (number, block) in blocks.iter().enumerate().skip(from.0) {
        if number > to.0 {
            break;
        }
        let mut all = Vec::new();
        pieces(block, &mut all);
        for (at, piece) in all.iter().enumerate() {
            let part = part_of(selection, number, at, piece.text.len());
            text += part
                .and_then(|part| piece.text.get(part))
                .unwrap_or_default();
            if (number, at) >= (from.0, from.1) && (number, at) < (to.0, to.1) {
                text += piece.after;
            }
        }
    }
    text
}

/// Puts what is selected on the clipboard.
pub(super) fn copy(stage: &mut Stage, cx: &mut Context<Stage>) {
    let view = &stage.blocks;
    let (Some(blocks), Some(selection)) = (view.blocks.clone(), view.range()) else {
        return;
    };
    let text = cx
        .background_executor()
        .spawn(async move { selected_text(&blocks, selection).replace('\n', "\r\n") });
    cx.spawn(async move |_, cx| {
        let text = text.await;
        cx.update(|cx| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text))
        });
    })
    .detach();
}

fn press(stage: &mut Stage, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Stage>) {
    let view = &mut stage.blocks;
    let Some(at) = view.at(event.position) else {
        return;
    };
    let within = |range: Range<usize>| Some(((at.0, at.1, range.start), (at.0, at.1, range.end)));
    let text = view.blocks.as_ref().and_then(|blocks| {
        let mut all = Vec::new();
        pieces(blocks.get(at.0)?, &mut all);
        Some(all.into_iter().nth(at.1)?.text.into_owned())
    });
    let text = text.unwrap_or_default();
    view.selection = match (event.click_count, view.selection) {
        (1, Some((from, _))) if event.modifiers.shift => Some((from, at)),
        (1, _) => Some((at, at)),
        (2, _) => within(word_around(&text, at.2)),
        _ => within(0..text.len()),
    };
    view.selecting = event.click_count == 1;
    cx.notify();
}

fn drag(stage: &mut Stage, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Stage>) {
    let view = &mut stage.blocks;
    if !view.selecting || event.pressed_button != Some(MouseButton::Left) {
        return;
    }
    let bounds = view.list.viewport_bounds();
    if event.position.y < bounds.top() {
        view.list.scroll_by(px(-20.));
    } else if event.position.y > bounds.bottom() {
        view.list.scroll_by(px(20.));
    }
    if let Some(at) = view.at(event.position)
        && let Some((_, to)) = &mut view.selection
    {
        *to = at;
    }
    cx.notify();
}

pub(super) fn render(
    stage: &mut Stage,
    blocks: Arc<[Block]>,
    _: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let zoom = stage.zoom_now(cx);
    let view = &mut stage.blocks;
    let same = view
        .blocks
        .as_ref()
        .is_some_and(|old| Arc::ptr_eq(old, &blocks));
    if !same {
        let count = view.list.item_count();
        // Pictures arrive later, in a second list of the same blocks. The place in the text stays.
        if count == blocks.len() {
            view.list.remeasure();
        } else {
            view.list.reset(blocks.len());
        }
        view.blocks = Some(blocks.clone());
    }
    if view.zoom != zoom {
        view.zoom = zoom;
        view.list.remeasure();
    }
    let this = cx.entity().downgrade();
    let place = stage.place;
    let state = stage.blocks.list.clone();
    let count = blocks.len();
    let selection = stage.blocks.range();
    stage.blocks.drawn.borrow_mut().clear();
    let flow = list(state.clone(), move |at, _, cx| {
        let (Some(block), Some(this)) = (blocks.get(at), this.upgrade()) else {
            return div().into_any_element();
        };
        this.update(cx, |stage, cx| {
            let theme = cx.theme();
            let mut look = Look {
                theme: &theme,
                zoom,
                pictures: &mut stage.blocks.pictures,
                number: at,
                texts: 0,
                selection,
                drawn: stage.blocks.drawn.clone(),
            };
            let content = look.block(block, at);
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(match place {
                    Place::Pane => px(16.),
                    Place::QuickLook => px(40.),
                })
                .when(at == 0, |first| first.pt(px(16.)))
                .when(at + 1 == count, |last| last.pb(px(24.)))
                .child(div().w_full().max_w(WIDEST * zoom).child(content))
                .into_any_element()
        })
    })
    .size_full();
    div()
        .size_full()
        .child(
            div()
                .id("blocks-text")
                .size_full()
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, cx.listener(press))
                .on_mouse_move(cx.listener(drag))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|stage, _, _, _| stage.blocks.selecting = false),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|stage, _, _, _| stage.blocks.selecting = false),
                )
                .child(flow),
        )
        .child(ListBar::new(stage.id("scroll"), &state))
        .into_any_element()
}

/// The scroll bar of a `list`, which has no [`ScrollHandle`] of its own: one stands in for it.
#[derive(IntoElement)]
struct ListBar {
    id: SharedString,
    state: ListState,
}

impl ListBar {
    fn new(id: SharedString, state: &ListState) -> Self {
        Self {
            id,
            state: state.clone(),
        }
    }
}

impl gpui::RenderOnce for ListBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shared =
            window.use_keyed_state(self.id.clone(), cx, |_, _| (ScrollHandle::new(), px(0.)));
        let (handle, told) = shared.read(cx).clone();
        let state = self.state;
        // The layout may round the position by a part of a pixel.
        if (handle.offset().y - told).abs() >= px(1.) {
            // The bar was dragged.
            state.set_offset_from_scrollbar(handle.offset());
        }
        let hidden = state.max_offset_for_scrollbar().y;
        let mut now = state.scroll_px_offset_for_scrollbar();
        // After End the list says that all of it is above the edge. The layout would bring the handle back into its range,
        // and that would look like the bar being dragged to where the end was before the last blocks were measured.
        now.y = now.y.max(-hidden);
        handle.set_offset(now);
        shared.update(cx, |shared, _| shared.1 = now.y);
        let view = state.viewport_bounds().size.height;
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("bar-space")
                    .size_full()
                    .overflow_hidden()
                    .track_scroll(&handle)
                    .child(div().w(px(1.)).h(view + hidden)),
            )
            .child(Scrollbar::vertical(self.id, &handle))
    }
}

struct Look<'a> {
    theme: &'a Theme,
    zoom: f32,
    pictures: &'a mut HashMap<usize, (Arc<Bitmap>, Pic)>,
    /// The number of the block, and of the texts that have been drawn of it.
    number: usize,
    texts: usize,
    selection: Option<(At, At)>,
    drawn: Rc<RefCell<Vec<Drawn>>>,
}

impl Look<'_> {
    /// A text that the mouse can select. `runs` have to fit it.
    fn text(&mut self, text: String, runs: Vec<TextRun>) -> AnyElement {
        let (block, number) = (self.number, self.texts);
        self.texts += 1;
        let part = self
            .selection
            .and_then(|selection| part_of(selection, block, number, text.len()))
            .filter(|part| text.get(part.clone()).is_some());
        let highlight = self.theme.colors.system_accent_color.opacity(0.35);
        let runs = match part {
            Some(part) => mark(runs, part, highlight),
            None => runs,
        };
        let text = StyledText::new(text).with_runs(runs);
        let (layout, drawn) = (text.layout().clone(), self.drawn.clone());
        let tell = canvas(
            move |bounds, _, _| {
                // The text has its place by now: it comes before this.
                drawn.borrow_mut().push(Drawn {
                    block,
                    text: number,
                    bounds,
                    layout,
                });
            },
            |_, _, _, _| {},
        );
        div()
            .relative()
            .w_full()
            .child(text)
            .child(tell.absolute().top_0().left_0().size_full())
            .into_any_element()
    }

    fn scale(&self) -> f32 {
        self.zoom * self.theme.fonts.scale
    }

    fn block(&mut self, block: &Block, at: usize) -> AnyElement {
        let colors = &self.theme.colors;
        match block {
            Block::Heading(level, rich) => {
                let size = match level {
                    0 | 1 => 26.,
                    2 => 20.,
                    3 => 17.,
                    _ => 14.,
                };
                let above = if at == 0 { 0. } else { 14. };
                div()
                    .pt(px(above) * self.zoom)
                    .pb(px(6.) * self.zoom)
                    .child(self.rich(rich, size, FontWeight::SEMIBOLD))
                    .into_any_element()
            }
            Block::Paragraph(rich) => div()
                .pb(px(8.) * self.zoom)
                .child(self.rich(rich, 14., FontWeight::NORMAL))
                .into_any_element(),
            Block::ListItem {
                depth,
                marker,
                text,
            } => {
                let sign: SharedString = match marker {
                    Marker::Bullet => {
                        ["\u{2022}", "\u{25E6}", "\u{25AA}"][usize::from(*depth) % 3].into()
                    }
                    Marker::Number(number) => number.to_string().into(),
                    Marker::Task(true) => "\u{2611}".into(),
                    Marker::Task(false) => "\u{2610}".into(),
                };
                let size = px(14.) * self.scale();
                let sign = div()
                    .flex_none()
                    .min_w(px(20.) * self.zoom)
                    .font(self.font(FontWeight::NORMAL))
                    .text_size(size)
                    .line_height((size * 1.45).round())
                    .text_color(colors.text_fill_color_primary)
                    .child(sign);
                let words =
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.rich(text, 14., FontWeight::NORMAL));
                let inset = px(20.) * f32::from((*depth).min(8)) * self.zoom;
                div()
                    .flex()
                    .when(text.rtl, |row| row.flex_row_reverse().pr(inset))
                    .when(!text.rtl, |row| row.pl(inset))
                    .gap(px(4.) * self.zoom)
                    .pb(px(4.) * self.zoom)
                    .child(sign)
                    .child(words)
                    .into_any_element()
            }
            Block::InItem { depth, block } => div()
                .pl(px(20.) * (f32::from((*depth).min(8)) + 1.2) * self.zoom)
                .child(self.block(block, at + 1))
                .into_any_element(),
            Block::Quote(blocks) => div()
                .mb(px(8.) * self.zoom)
                .pl(px(12.) * self.zoom)
                .border_l_2()
                .border_color(colors.control_strong_stroke_color_default)
                .text_color(colors.text_fill_color_secondary)
                .children(
                    blocks
                        .iter()
                        .map(|block| self.block(block, at + 1))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            Block::Code(_, code) => {
                let size = px(13.) * self.scale();
                let code = shown_code(code);
                let run = TextRun {
                    len: code.len(),
                    font: self.theme.fonts.mono.clone(),
                    color: colors.text_fill_color_primary,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                div()
                    .mb(px(8.) * self.zoom)
                    .p(px(10.) * self.zoom)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .bg(colors.subtle_fill_color_secondary)
                    .text_size(size)
                    .line_height((size * 1.4).round())
                    .overflow_hidden()
                    .child(self.text(code, vec![run]))
                    .into_any_element()
            }
            Block::Table {
                rows,
                header_rows,
                rtl,
            } => self.table(rows, *header_rows, *rtl),
            Block::Picture { bitmap, size, .. } => {
                // Points of the page: 96 of the screen are 72 of them.
                let wide = px(size.0 * 4. / 3.) * self.zoom;
                self.picture(bitmap, wide, size.0 / size.1.max(0.1))
            }
            Block::PictureSpace(size) => div()
                .mb(px(8.) * self.zoom)
                .max_w_full()
                .w(px(size.0 * 4. / 3.) * self.zoom)
                .h(px(size.1 * 4. / 3.) * self.zoom)
                .bg(colors.subtle_fill_color_secondary)
                .into_any_element(),
            Block::PictureFile { alt, path } => {
                self.missing(if alt.is_empty() { path } else { alt })
            }
            Block::PictureMissing(reason) => self.missing(reason),
            Block::Rule => div()
                .my(px(12.) * self.zoom)
                .h(px(1.))
                .bg(colors.divider_stroke_color_default)
                .into_any_element(),
            Block::PageBreak => div()
                .my(px(16.) * self.zoom)
                .border_t_1()
                .border_dashed()
                .border_color(colors.control_strong_stroke_color_default)
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn missing(&self, text: &str) -> AnyElement {
        let colors = &self.theme.colors;
        div()
            .mb(px(8.) * self.zoom)
            .px(px(12.))
            .py(px(8.))
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .text_size(px(12.) * self.scale())
            .text_color(colors.text_fill_color_secondary)
            .child(format!("Picture: {text}"))
            .into_any_element()
    }

    fn picture(&mut self, bitmap: &Arc<Bitmap>, wide: Pixels, shape: f32) -> AnyElement {
        let picture = self
            .pictures
            .entry(Arc::as_ptr(bitmap) as usize)
            .or_insert_with(|| (bitmap.clone(), Pic::new(Bitmap::clone(bitmap))))
            .1
            .image
            .clone();
        div()
            .mb(px(8.) * self.zoom)
            .w(wide)
            .max_w_full()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let at = window.pixel_snap_bounds(bounds);
                        window
                            .paint_image(at, at, Default::default(), picture.clone(), 0, false)
                            .ok();
                    },
                )
                .w_full()
                .aspect_ratio(shape.clamp(0.02, 50.)),
            )
            .into_any_element()
    }

    fn table(&mut self, rows: &[Vec<Rich>], header_rows: u8, rtl: bool) -> AnyElement {
        let colors = &self.theme.colors;
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        // Shared out by how much is in them, so that a column of numbers does not get as much as one of sentences.
        let weights: Vec<f32> = (0..columns)
            .map(|column| {
                let longest = rows
                    .iter()
                    .take(60)
                    .filter_map(|row| row.get(column))
                    .map(|cell| cell.text.chars().count());
                (longest.max().unwrap_or(1) as f32).clamp(4., 40.)
            })
            .collect();
        let edge = colors.control_stroke_color_default;
        div()
            .mb(px(12.) * self.zoom)
            .w_full()
            .border_t_1()
            .border_l_1()
            .border_color(edge)
            .children(rows.iter().enumerate().map(|(number, row)| {
                let head = number < usize::from(header_rows);
                let cells = weights.iter().enumerate();
                let cells: Vec<_> = cells
                    .map(|(column, weight)| {
                        let mut cell = div()
                            .flex_basis(px(0.))
                            .min_w_0()
                            .border_r_1()
                            .border_b_1()
                            .border_color(edge)
                            .px(px(6.) * self.zoom)
                            .py(px(4.) * self.zoom)
                            .overflow_hidden();
                        cell.style().flex_grow = Some(*weight);
                        let strength = if head {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        };
                        cell.children(row.get(column).map(|text| self.rich(text, 13., strength)))
                    })
                    .collect();
                div()
                    .flex()
                    .when(rtl, |row| row.flex_row_reverse())
                    .when(head, |row| row.bg(colors.subtle_fill_color_secondary))
                    .children(cells)
            }))
            .into_any_element()
    }

    fn rich(&mut self, rich: &Rich, size: f32, weight: FontWeight) -> AnyElement {
        let size = px(size) * self.scale();
        let plain = |look: &Self| vec![look.run(rich.text.len(), &RunStyle::default(), weight)];
        let runs = self
            .runs(&rich.text, &rich.runs, weight)
            .unwrap_or_else(|| plain(self));
        let to_right = match rich.align {
            Align::End => !rich.rtl,
            Align::Start | Align::Justify => rich.rtl,
            Align::Center => false,
        };
        // An empty one is as high as any.
        let (text, runs) = if rich.text.is_empty() {
            (
                " ".to_owned(),
                vec![self.run(1, &RunStyle::default(), weight)],
            )
        } else {
            (rich.text.clone(), runs)
        };
        div()
            .w_full()
            .text_size(size)
            .line_height((size * 1.45).round())
            .when(to_right, |text| text.text_right())
            .when(rich.align == Align::Center, |text| text.text_center())
            .child(self.text(text, runs))
            .into_any_element()
    }

    fn font(&self, weight: FontWeight) -> Font {
        let mut font = self.theme.fonts.text.clone();
        font.weight = weight;
        font
    }

    /// The styles as GPUI wants them: without gaps, on whole letters. `None` if they do not fit the text.
    fn runs(
        &self,
        text: &str,
        runs: &[(Range<u32>, RunStyle)],
        weight: FontWeight,
    ) -> Option<Vec<TextRun>> {
        let mut out = Vec::with_capacity(runs.len() * 2 + 1);
        let plain = RunStyle::default();
        let mut at = 0;
        for (range, style) in runs {
            let (start, end) = (range.start as usize, range.end as usize);
            if start < at || end > text.len() || start >= end {
                continue;
            }
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                return None;
            }
            if start > at {
                out.push(self.run(start - at, &plain, weight));
            }
            out.push(self.run(end - start, style, weight));
            at = end;
        }
        if at < text.len() {
            out.push(self.run(text.len() - at, &plain, weight));
        }
        Some(out)
    }

    fn run(&self, len: usize, style: &RunStyle, weight: FontWeight) -> TextRun {
        let colors = &self.theme.colors;
        let mut font = if style.code {
            self.theme.fonts.mono.clone()
        } else {
            self.font(weight)
        };
        if style.bold {
            font.weight = FontWeight::BOLD;
        }
        if style.italic {
            font.style = FontStyle::Italic;
        }
        let color = match (&style.link, style.color) {
            (Some(_), _) => colors.accent_text_fill_color_primary,
            (None, Some(color)) => {
                readable(color, self.theme.mode).unwrap_or(colors.text_fill_color_primary)
            }
            (None, None) => colors.text_fill_color_primary,
        };
        TextRun {
            len,
            font,
            color,
            background_color: style.code.then_some(colors.subtle_fill_color_secondary),
            underline: (style.underline || style.link.is_some()).then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: style.strike.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(color),
            }),
        }
    }
}

/// A colour of the document, unless it was made for white paper and nobody could read it here.
fn readable([r, g, b]: [u8; 3], mode: ThemeMode) -> Option<Hsla> {
    let light = (f32::from(r) * 0.3 + f32::from(g) * 0.59 + f32::from(b) * 0.11) / 255.;
    let fits = match mode {
        ThemeMode::Light => light < 0.65,
        ThemeMode::Dark => light > 0.4,
    };
    let value = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    fits.then(|| gpui::rgb(value).into())
}

#[cfg(test)]
mod tests {
    use bex_ui::ThemeChoice;
    use gpui::{Render, TestAppContext};

    use super::*;

    fn rich(text: &str) -> Rich {
        Rich {
            text: text.to_owned(),
            ..Rich::default()
        }
    }

    #[test]
    fn what_is_selected_is_copied() {
        let blocks = [
            Block::Heading(1, rich("Title")),
            Block::Quote(vec![
                Block::Paragraph(rich("said")),
                Block::Code(None, "a\tb\n".into()),
            ]),
            Block::Rule,
            Block::Table {
                rows: vec![vec![rich("a"), rich("b")], vec![rich("c"), rich("d")]],
                header_rows: 1,
                rtl: false,
            },
            Block::Paragraph(rich("\u{5e9}\u{5dc}\u{5d5}\u{5dd}")),
        ];
        let all = "Title\nsaid\na    b\na\tb\nc\td\n\u{5e9}\u{5dc}\u{5d5}\u{5dd}\n";
        assert_eq!(text_of(&blocks, usize::MAX), all);
        let mut view = BlocksView::default();
        view.select_all();
        let selection = view.range().unwrap();
        assert_eq!(selected_text(&blocks, selection), all);
        // From the middle of a word to the first letter of another, whichever end came first.
        view.selection = Some(((4, 0, 2), (0, 0, 2)));
        let selection = view.range().unwrap();
        assert_eq!(
            selected_text(&blocks, selection),
            "tle\nsaid\na    b\na\tb\nc\td\n\u{5e9}"
        );
        assert_eq!(selected_text(&blocks, ((3, 1, 0), (3, 2, 1))), "b\nc");
        assert_eq!(selected_text(&blocks, ((1, 0, 1), (1, 0, 3))), "ai");
        view.selection = Some(((1, 0, 1), (1, 0, 1)));
        assert!(!view.has_selection());
    }

    #[test]
    fn a_selection_that_does_not_fit_is_no_crash() {
        let blocks = [Block::Paragraph(rich("\u{5e9}\u{5dc}"))];
        assert_eq!(selected_text(&blocks, ((0, 0, 1), (0, 0, 3))), "");
        assert_eq!(selected_text(&blocks, ((0, 0, 2), (9, 9, 90))), "\u{5dc}\n");
        assert_eq!(selected_text(&blocks, ((5, 0, 2), (9, 9, 90))), "");
    }

    struct Document(ListState);

    impl Render for Document {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(300.))
                .h(px(400.))
                .child(
                    list(self.0.clone(), |_, _, _| {
                        div().h(px(90.)).into_any_element()
                    })
                    .size_full(),
                )
                .child(ListBar::new("bar".into(), &self.0))
        }
    }

    #[gpui::test]
    fn end_goes_to_the_end_and_stays_there(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        // Blocks far below are not measured until they come near.
        let list = ListState::new(100, ListAlignment::Top, px(100.));
        let state = list.clone();
        let (document, mut cx) = cx.add_window_view(|_, _| Document(state));
        let mut top_after = |act: &dyn Fn()| {
            act();
            // The bar takes part in the second picture.
            for _ in 0..3 {
                document.update(&mut cx, |_, cx| cx.notify());
                cx.run_until_parked_with_frame();
            }
            list.logical_scroll_top()
        };
        let top = top_after(&|| list.scroll_by(px(360.)));
        assert_eq!((top.item_ix, top.offset_in_item), (4, px(0.)));
        // 400 of 9,000 pixels are visible: four blocks and 40 pixels of the one before.
        let top = top_after(&|| list.scroll_to_end());
        assert_eq!((top.item_ix, top.offset_in_item), (95, px(50.)));
        let top = top_after(&|| list.scroll_to(Default::default()));
        assert_eq!((top.item_ix, top.offset_in_item), (0, px(0.)));
    }
}
