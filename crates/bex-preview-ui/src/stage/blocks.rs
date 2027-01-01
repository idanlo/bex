//! Word documents and Markdown: text that flows into the width there is.

use std::{
    borrow::Cow, cell::RefCell, cmp::Ordering, collections::HashMap, ops::Range, rc::Rc, sync::Arc,
};

use bex_platform::Format;
use bex_preview::{
    Bitmap,
    model::{Align, Block, Column, Marker, Rich, RunStyle, columns as columns_of, is_number},
    pipeline::State,
};
use bex_ui::{ActiveTheme as _, ControlExt as _, Scrollbar, Theme, ThemeMode, metrics};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, ClipboardKind, Context, CursorStyle, Font, FontStyle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ListAlignment, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, StrikethroughStyle, Styled as _,
    StyledText, TextLayout, TextRun, UnderlineStyle, Window, canvas, container_query, div, list,
    point, prelude::FluentBuilder as _, px,
};

use super::{
    Stage,
    both_ways::{BothWays, BothWaysLayout, RIGHT_TO_LEFT, has_right_to_left},
    mark,
    whole::Whole,
    word_around,
};
use crate::{
    previews::{Pic, Place, Previews},
    text_edit::letters,
    words,
};

/// Longer lines are hard to follow.
const WIDEST: Pixels = px(720.);

/// A paragraph is found in the source of its document by this many letters,
const FIRST_LETTERS: usize = 20;
/// and the first one that has any is looked for among so many, after a picture or a line.
const SEARCHED: usize = 20;

/// A place in the text: the block, which of the texts in it, and a byte of that.
type At = (usize, usize, usize);

/// A text of the last frame, for the mouse.
struct Drawn {
    block: usize,
    text: usize,
    bounds: Bounds<Pixels>,
    layout: Layout,
}

/// The tables that were drawn: by their address if they come in parts, which share their columns, else by the number of
/// the block and of its first text.
type Tables = HashMap<(usize, usize), TableState>;

struct TableState {
    columns: Arc<[Column]>,
    /// How wide each column has to be so that no number and no short word in it is broken, at this size of the letters.
    least: Vec<Pixels>,
    scale: f32,
    /// A table that needs more than there is goes sideways, all of its parts together.
    handle: ScrollHandle,
}

/// The table that goes sideways and on below the view, in this frame. The bar at its end cannot be seen.
type Below = Rc<RefCell<Option<ScrollHandle>>>;

/// Finds the letter at a point.
enum Layout {
    Usual(TextLayout),
    BothWays(BothWaysLayout),
    /// The text was drawn with a space before the tabs at these places.
    WithTabs(Vec<usize>, Box<Layout>),
}

impl Layout {
    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        match self {
            Self::Usual(layout) => {
                let (Ok(byte) | Err(byte)) = layout.index_for_position(position);
                byte
            }
            Self::BothWays(layout) => layout.index_for_position(position),
            Self::WithTabs(tabs, layout) => {
                without_spaces(layout.index_for_position(position), tabs)
            }
        }
    }
}

pub(super) struct BlocksView {
    pub list: ListState,
    blocks: Option<Arc<[Block]>>,
    /// What was at the top before the file was read again, until as much of it is there.
    stays: Option<ListOffset>,
    /// Where the selection began and where it is now.
    selection: Option<(At, At)>,
    selecting: bool,
    drawn: Rc<RefCell<Vec<Drawn>>>,
    zoom: f32,
    /// The pictures in the text, by the address of their pixels, which are kept so that no other gets it.
    pictures: HashMap<usize, (Arc<Bitmap>, Pic)>,
    tables: Tables,
    below: Below,
}

impl Default for BlocksView {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            blocks: None,
            stays: None,
            selection: None,
            selecting: false,
            drawn: Rc::default(),
            zoom: 1.,
            pictures: HashMap::new(),
            tables: Tables::new(),
            below: Below::default(),
        }
    }
}

impl BlocksView {
    pub fn reset(&mut self, cx: &mut App) {
        for (_, picture) in std::mem::take(&mut self.pictures).into_values() {
            cx.drop_image(picture.image, None);
        }
        self.show(None, cx);
        *self = Self::default();
    }

    /// Takes other blocks of the same file, and what is at the top stays there. `height`: what one usually has. `last`: no
    /// more of them come.
    fn take(&mut self, blocks: Arc<[Block]>, height: Option<Pixels>, last: bool, cx: &App) {
        let count = blocks.len();
        // Pictures arrive later, in a second list of the same blocks.
        if self.list.item_count() == count {
            self.list.remeasure();
        } else {
            // Of a document that is read again the first blocks may come alone.
            let top = self
                .stays
                .take()
                .unwrap_or_else(|| self.list.logical_scroll_top());
            match height {
                Some(height) => self.list.reset_with_uniform_height(count, height),
                None => self.list.reset(count),
            }
            self.list.scroll_to(top);
            self.stays = (top.item_ix >= count && !last).then_some(top);
        }
        self.tables.clear();
        self.show(Some(blocks), cx);
    }

    /// The first letters of the first block on the screen that has any, and how many blocks before it have them as well.
    /// `None` at the start, and where no text follows.
    pub fn words_at_top(&self) -> Option<(String, usize)> {
        let blocks = self.blocks.as_ref()?;
        let top = self.list.logical_scroll_top();
        if top.item_ix == 0 && top.offset_in_item <= px(0.) {
            return None;
        }
        let first_words = |block: &Block| {
            let mut all = Vec::new();
            pieces(block, &mut all);
            let lines = all.iter().flat_map(|piece| piece.text.lines());
            let mut words = lines.map(letters).filter(|words| !words.is_empty());
            words.next().unwrap_or_default()
        };
        let (at, mut words) = (top.item_ix..blocks.len())
            .take(SEARCHED)
            .map(|at| (at, first_words(&blocks[at])))
            .find(|(_, words)| !words.is_empty())?;
        // A line of the source may be shorter than the paragraph, and have the address of a link in it.
        if let Some((end, _)) = words.char_indices().nth(FIRST_LETTERS) {
            words.truncate(end);
        }
        let before = blocks[..at].iter();
        let before = before.filter(|block| first_words(block).contains(&words));
        let before = before.count();
        Some((words, before))
    }

    fn show(&mut self, blocks: Option<Arc<[Block]>>, cx: &App) {
        if let Some(old) = std::mem::replace(&mut self.blocks, blocks) {
            // This may be the last to hold them, and freeing hundreds of thousands of cells takes a while.
            cx.background_executor()
                .spawn(async move { drop(old) })
                .detach();
        }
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
        let byte = nearest.layout.index_for_position(position);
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
        Block::Code(_, code) => add(shown_code(code, true).into(), "\n"),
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
        // The next part goes on in the same line, or this one ends with its line break.
        Block::Part {
            block, last: false, ..
        } => match &**block {
            Block::Heading(_, rich)
            | Block::Paragraph(rich)
            | Block::ListItem { text: rich, .. } => {
                add(rich.text.as_str().into(), "");
            }
            Block::Code(_, code) => add(shown_code(code, false).into(), ""),
            block => pieces(block, out),
        },
        Block::Part { block, .. } => pieces(block, out),
        _ => {}
    }
}

/// Code as it is drawn. The end of it is only trimmed where nothing follows.
fn shown_code(code: &str, last: bool) -> String {
    let code = if last { code.trim_end() } else { code };
    code.replace('\t', "    ")
}

/// A text without the line break at its end, which would be drawn as an empty line before what follows in the next part.
fn until_break(text: &str, last: bool) -> &str {
    match text.strip_suffix('\n') {
        Some(text) if !last => text,
        _ => text,
    }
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

/// How high the parts of a long table are, for the scroll bar as long as most of them have not been drawn. `None` for a
/// document that is something else than one table.
fn usual_height(blocks: &[Block]) -> Option<Pixels> {
    let rows = blocks.iter().filter_map(|block| match block {
        Block::Part { block, .. } => match &**block {
            Block::Table { rows, .. } => Some(rows.len()),
            _ => None,
        },
        _ => None,
    });
    let (parts, rows) = rows.fold((0, 0), |(parts, all), rows| (parts + 1, all + rows));
    // One line of text with its space and its edge.
    (parts > blocks.len() / 2).then(|| px(28.) * (rows as f32 / parts as f32))
}

/// The space at the left and the right of the text.
fn space_beside(place: Place) -> Pixels {
    match place {
        Place::Pane => px(16.),
        Place::QuickLook => px(40.),
    }
}

pub(super) fn render(
    stage: &mut Stage,
    blocks: Arc<[Block]>,
    state: State,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let zoom = stage.zoom_now(cx);
    let view = &mut stage.blocks;
    let same = view
        .blocks
        .as_ref()
        .is_some_and(|old| Arc::ptr_eq(old, &blocks));
    if !same {
        let height = usual_height(&blocks).map(|height| height * zoom);
        view.take(blocks.clone(), height, state == State::Ready, cx);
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
    let below = stage.blocks.below.clone();
    below.take();
    let bar = stage.id("scroll_across");
    let flow = list(state.clone(), move |at, window, cx| {
        let (Some(block), Some(this)) = (blocks.get(at), this.upgrade()) else {
            return div().into_any_element();
        };
        this.update(cx, |stage, cx| {
            let theme = cx.theme();
            let format = Previews::environment(cx).services.format.clone();
            let (note_id, table_id) = (stage.id("first_only"), stage.id("table_scroll"));
            let mut look = Look {
                theme: &theme,
                zoom,
                window,
                pictures: &mut stage.blocks.pictures,
                tables: &mut stage.blocks.tables,
                below: stage.blocks.below.clone(),
                number: at,
                texts: 0,
                selection,
                drawn: stage.blocks.drawn.clone(),
                format,
                note_id,
                table_id,
            };
            let content = look.block(block, at);
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(space_beside(place))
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
        .child(
            // Known once the list before it has its place.
            container_query(move |_, _, _| {
                let table = below.borrow().clone();
                div()
                    .size_full()
                    .flex()
                    .items_end()
                    .justify_center()
                    .px(space_beside(place))
                    .children(table.map(|table| {
                        div()
                            .relative()
                            .w_full()
                            .max_w(WIDEST * zoom)
                            .h(metrics::SCROLLBAR_LANE)
                            .child(Scrollbar::horizontal(bar, &table))
                    }))
            })
            .absolute()
            .top_0()
            .left_0(),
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
    window: &'a Window,
    pictures: &'a mut HashMap<usize, (Arc<Bitmap>, Pic)>,
    tables: &'a mut Tables,
    below: Below,
    /// The number of the block, and of the texts that have been drawn of it.
    number: usize,
    texts: usize,
    selection: Option<(At, At)>,
    drawn: Rc<RefCell<Vec<Drawn>>>,
    format: Arc<dyn Format>,
    note_id: SharedString,
    table_id: SharedString,
}

/// Which ends of a block are in what is drawn. The space around it is only there, and the parts of a long one touch.
#[derive(Clone, Copy)]
struct Ends {
    first: bool,
    last: bool,
}

impl Ends {
    const BOTH: Self = Self {
        first: true,
        last: true,
    };
}

impl Look<'_> {
    /// A text that the mouse can select. `runs` have to fit it. `rtl`: the paragraph runs from right to left.
    fn text(&mut self, text: String, runs: Vec<TextRun>, rtl: bool) -> AnyElement {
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
        // A tab goes on to the next stop, which can be right at the end of a word.
        let tabs: Vec<usize> = text.match_indices('\t').map(|(at, _)| at).collect();
        let (text, runs) = if tabs.is_empty() {
            (text, runs)
        } else {
            (text.replace('\t', " \t"), with_tabs(runs, &tabs))
        };
        let (text, layout) = if has_right_to_left(&text) {
            let text = BothWays::new(text, runs, rtl);
            let layout = Layout::BothWays(text.layout().clone());
            (text.into_any_element(), layout)
        } else {
            let text = StyledText::new(text).with_runs(runs);
            let layout = Layout::Usual(text.layout().clone());
            (text.into_any_element(), layout)
        };
        let layout = if tabs.is_empty() {
            layout
        } else {
            Layout::WithTabs(tabs, Box::new(layout))
        };
        let drawn = self.drawn.clone();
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
        match block {
            Block::Part {
                block,
                first,
                last,
                columns,
            } => {
                let ends = Ends {
                    first: *first,
                    last: *last,
                };
                self.part(block, at, ends, columns.as_ref())
            }
            block => self.part(block, at, Ends::BOTH, None),
        }
    }

    fn part(
        &mut self,
        block: &Block,
        at: usize,
        ends: Ends,
        columns: Option<&Arc<[Column]>>,
    ) -> AnyElement {
        let colors = &self.theme.colors;
        let Ends { first, last } = ends;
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
                    .when(first, |text| text.pt(px(above) * self.zoom))
                    .when(last, |text| text.pb(px(6.) * self.zoom))
                    .child(self.rich(rich, size, FontWeight::SEMIBOLD, last))
                    .into_any_element()
            }
            Block::Paragraph(rich) => div()
                .when(last, |text| text.pb(px(8.) * self.zoom))
                .child(self.rich(rich, 14., FontWeight::NORMAL, last))
                .into_any_element(),
            Block::ListItem {
                depth,
                marker,
                text,
            } => {
                let sign: SharedString = match marker {
                    // Its place stays, so that the text goes on where it did before.
                    _ if !first => "".into(),
                    Marker::Bullet => {
                        ["\u{2022}", "\u{25E6}", "\u{25AA}"][usize::from(*depth) % 3].into()
                    }
                    // The dot is at the left of the number where the text runs to the left.
                    Marker::Number(number) if text.rtl => format!("{RIGHT_TO_LEFT}{number}").into(),
                    Marker::Number(number) => number.to_string().into(),
                    Marker::Task(true) => "\u{2611}".into(),
                    Marker::Task(false) => "\u{2610}".into(),
                };
                let size = px(14.) * self.scale();
                let sign = div()
                    .flex_none()
                    .min_w(px(20.) * self.zoom)
                    .when(text.rtl, |sign| sign.text_right())
                    .font(self.font(FontWeight::NORMAL))
                    .text_size(size)
                    .line_height((size * 1.45).round())
                    .text_color(colors.text_fill_color_primary)
                    .child(sign);
                let words =
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.rich(text, 14., FontWeight::NORMAL, last));
                let inset = px(20.) * f32::from((*depth).min(8)) * self.zoom;
                div()
                    .flex()
                    .when(text.rtl, |row| row.flex_row_reverse().pr(inset))
                    .when(!text.rtl, |row| row.pl(inset))
                    .gap(px(4.) * self.zoom)
                    .when(last, |row| row.pb(px(4.) * self.zoom))
                    .child(sign)
                    .child(words)
                    .into_any_element()
            }
            Block::InItem { depth, block } => div()
                .pl(px(20.) * (f32::from((*depth).min(8)) + 1.2) * self.zoom)
                .child(self.block(block, at + 1))
                .into_any_element(),
            Block::Quote(blocks) => div()
                .when(last, |quote| quote.mb(px(8.) * self.zoom))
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
                let code = until_break(&shown_code(code, last), last).to_owned();
                let run = TextRun {
                    len: code.len(),
                    font: self.theme.fonts.mono.clone(),
                    color: colors.text_fill_color_primary,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let inset = px(10.) * self.zoom;
                div()
                    .px(inset)
                    .when(first, |code| {
                        code.pt(inset).rounded_t(metrics::CONTROL_CORNER_RADIUS)
                    })
                    .when(last, |code| {
                        code.pb(inset)
                            .mb(px(8.) * self.zoom)
                            .rounded_b(metrics::CONTROL_CORNER_RADIUS)
                    })
                    .bg(colors.subtle_fill_color_secondary)
                    .text_size(size)
                    .line_height((size * 1.4).round())
                    .overflow_hidden()
                    .child(self.text(code, vec![run], false))
                    .into_any_element()
            }
            Block::Table {
                rows,
                header_rows,
                rtl,
            } => self.table(rows, *header_rows, *rtl, columns, ends),
            Block::FirstRows(rows) => {
                let text = words::first_rows(*rows, self.format.as_ref());
                div()
                    .pb(px(12.) * self.zoom)
                    .text_size(px(12.) * self.scale())
                    .text_color(colors.text_fill_color_secondary)
                    .child(text.clone())
                    .control(self.note_id.clone(), Role::Label, text)
                    .into_any_element()
            }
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

    /// What is known of a table, with its columns measured for the size of the letters.
    fn table_state(
        &mut self,
        rows: &[Vec<Rich>],
        header_rows: u8,
        given: Option<&Arc<[Column]>>,
    ) -> &TableState {
        let key = match given {
            Some(columns) => (Arc::as_ptr(columns) as *const () as usize, usize::MAX),
            None => (self.number, self.texts),
        };
        let scale = self.scale();
        let (columns, handle) = match self.tables.remove(&key) {
            Some(state) if state.scale == scale => {
                return self.tables.entry(key).or_insert(state);
            }
            Some(state) => (state.columns, state.handle),
            None => {
                let columns = given.cloned();
                let columns = columns.unwrap_or_else(|| columns_of(rows, header_rows));
                (columns, ScrollHandle::new())
            }
        };
        let least = columns.iter().map(|column| self.least(column)).collect();
        self.tables.entry(key).or_insert(TableState {
            columns,
            least,
            scale,
            handle,
        })
    }

    /// How wide a column has to be, with the space and the line at the sides of its texts.
    fn least(&self, column: &Column) -> Pixels {
        let words = column.words.iter().filter_map(|word| {
            let text = SharedString::from(word.text.text.clone());
            let runs = self.runs(&text, &word.text.runs, strength(word.header))?;
            let system = self.window.text_system();
            let line = system.shape_line(text, px(CELL_TEXT) * self.scale(), &runs, None);
            Some(line.width())
        });
        // A pixel more, because the layout puts the cells on whole pixels.
        words.fold(px(0.), Pixels::max).ceil() + px(6.) * self.zoom * 2. + px(2.)
    }

    fn table(
        &mut self,
        rows: &[Vec<Rich>],
        header_rows: u8,
        rtl: bool,
        columns: Option<&Arc<[Column]>>,
        ends: Ends,
    ) -> AnyElement {
        let colors = &self.theme.colors;
        let edge = colors.control_stroke_color_default;
        let bar = SharedString::from(format!("{}.{}.{}", self.table_id, self.number, self.texts));
        let state = self.table_state(rows, header_rows, columns);
        let (columns, handle) = (state.columns.clone(), state.handle.clone());
        let least = state.least.clone();
        // A table from right to left begins at the right, and stays there while the pane changes its size. The layout
        // takes this back to what there is.
        if rtl && handle.offset().x <= -handle.max_offset().x {
            handle.set_offset(point(px(-1e6), px(0.)));
        }
        let all = least.iter().fold(px(1.), |all, least| all + *least);
        let rows = rows.iter().enumerate().map(|(number, row)| {
            let head = number < usize::from(header_rows);
            let cells = columns.iter().zip(&least).enumerate();
            let cells: Vec<_> = cells
                .map(|(column, (share, least))| {
                    let mut cell = div()
                        .flex_basis(px(0.))
                        .min_w(*least)
                        .border_r_1()
                        .border_b_1()
                        .border_color(edge)
                        .px(px(6.) * self.zoom)
                        .py(px(4.) * self.zoom)
                        .overflow_hidden();
                    cell.style().flex_grow = Some(share.weight);
                    cell.children(row.get(column).map(|text| {
                        let shown = self.rich(text, CELL_TEXT, strength(head), true);
                        if is_number(&text.text) {
                            let size = px(CELL_TEXT) * self.scale();
                            let run = self.run(1, &RunStyle::default(), strength(head));
                            Whole::new(shown, run, size, row_height(size)).into_any_element()
                        } else {
                            shown
                        }
                    }))
                })
                .collect();
            div()
                .flex()
                .when(rtl, |row| row.flex_row_reverse())
                .when(head, |row| row.bg(colors.subtle_fill_color_secondary))
                .children(cells)
        });
        let rows: Vec<_> = rows.collect();
        let (below, table) = (self.below.clone(), handle.clone());
        let goes_on = canvas(
            move |bounds, window, _| {
                let end = window.content_mask().bounds.bottom();
                // The line of the table's own bar is in the middle of its lane: until then there would be two.
                let own_bar = bounds.bottom() - metrics::SCROLLBAR_LANE / 2.;
                let is_cut = bounds.top() < end && own_bar > end;
                if is_cut && table.max_offset().x > px(0.) {
                    *below.borrow_mut() = Some(table);
                }
            },
            |_, _, _, _| {},
        );
        div()
            .relative()
            .w_full()
            // The bar has its place in here.
            .when(ends.last, |table| table.pb(px(12.) * self.zoom))
            .child(
                div()
                    .id(SharedString::from(format!("{bar}.view")))
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&handle)
                    .child(
                        div()
                            .w_full()
                            .min_w(all)
                            .when(ends.first, |table| table.border_t_1())
                            .border_l_1()
                            .border_color(edge)
                            .children(rows),
                    ),
            )
            .child(goes_on.absolute().top_0().left_0().size_full())
            .when(ends.last, |table| {
                table.child(Scrollbar::horizontal(bar, &handle))
            })
            .into_any_element()
    }

    /// `last`: nothing of this text comes after it.
    fn rich(&mut self, rich: &Rich, size: f32, weight: FontWeight, last: bool) -> AnyElement {
        let size = px(size) * self.scale();
        let text = until_break(&rich.text, last);
        let plain = |look: &Self| vec![look.run(text.len(), &RunStyle::default(), weight)];
        let runs = self
            .runs(text, &rich.runs, weight)
            .unwrap_or_else(|| plain(self));
        let to_right = match rich.align {
            Align::End => !rich.rtl,
            Align::Start | Align::Justify => rich.rtl,
            Align::Center => false,
        };
        // An empty one is as high as any.
        let (text, runs) = if text.is_empty() {
            (
                " ".to_owned(),
                vec![self.run(1, &RunStyle::default(), weight)],
            )
        } else {
            (text.to_owned(), runs)
        };
        div()
            .w_full()
            .text_size(size)
            .line_height(row_height(size))
            .when(to_right, |text| text.text_right())
            .when(rich.align == Align::Center, |text| text.text_center())
            .child(self.text(text, runs, rich.rtl))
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

/// The size of the letters in a table.
const CELL_TEXT: f32 = 13.;

fn row_height(size: Pixels) -> Pixels {
    (size * 1.45).round()
}

fn strength(header: bool) -> FontWeight {
    if header {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::NORMAL
    }
}

/// The runs of a text that gets one byte more before each of these places.
fn with_tabs(mut runs: Vec<TextRun>, tabs: &[usize]) -> Vec<TextRun> {
    let mut end = 0;
    for run in &mut runs {
        let start = end;
        end += run.len;
        run.len += tabs
            .iter()
            .filter(|tab| (start..end).contains(*tab))
            .count();
    }
    runs
}

/// The place in a text of one in what was drawn of it, with a space before each of these tabs.
fn without_spaces(at: usize, tabs: &[usize]) -> usize {
    let spaces = tabs.iter().enumerate();
    at - spaces.take_while(|(n, tab)| **tab + n < at).count()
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

    #[gpui::test]
    fn what_is_at_the_top_stays_when_the_file_is_read_again(cx: &mut TestAppContext) {
        let blocks = |count| -> Arc<[Block]> {
            let block = |n| Block::Paragraph(rich(&format!("number {n}")));
            (0..count).map(block).collect()
        };
        let mut view = BlocksView::default();
        let top = |view: &BlocksView| {
            let top = view.list.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        cx.update(|cx| {
            view.take(blocks(100), None, true, cx);
            assert_eq!((top(&view), view.words_at_top()), ((0, px(0.)), None));
            view.list.scroll_to(ListOffset {
                item_ix: 70,
                offset_in_item: px(5.),
            });
            view.take(blocks(101), None, true, cx);
            assert_eq!(top(&view), (70, px(5.)));
            assert_eq!(view.words_at_top(), Some(("number70".into(), 0)));
            // A long document comes in parts.
            view.take(blocks(20), None, false, cx);
            view.take(blocks(110), None, true, cx);
            assert_eq!(top(&view), (70, px(5.)));
            // It is shorter now, and stays so.
            view.take(blocks(20), None, true, cx);
            view.list.scroll_to(Default::default());
            view.take(blocks(200), None, true, cx);
            assert_eq!(top(&view), (0, px(0.)));
            // The same words as in others before.
            let twice: Vec<_> = blocks(3).iter().chain(blocks(3).iter()).cloned().collect();
            view.take(twice.into(), None, true, cx);
            view.list.scroll_to(ListOffset {
                item_ix: 4,
                offset_in_item: px(0.),
            });
            assert_eq!(view.words_at_top(), Some(("number1".into(), 1)));
        });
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

    /// Blocks below each other, drawn like those of a list, and the places of their texts.
    struct Drawing {
        blocks: Vec<Block>,
        drawn: Rc<RefCell<Vec<Drawn>>>,
        tables: Tables,
        width: Pixels,
    }

    impl Render for Drawing {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = cx.theme();
            self.drawn.borrow_mut().clear();
            let blocks = self.blocks.iter().enumerate().map(|(number, block)| {
                Look {
                    theme: &theme,
                    zoom: 1.,
                    window,
                    pictures: &mut HashMap::new(),
                    tables: &mut self.tables,
                    below: Below::default(),
                    number,
                    texts: 0,
                    selection: None,
                    drawn: self.drawn.clone(),
                    format: bex_platform::Services::new().format,
                    note_id: "first_only".into(),
                    table_id: "table_scroll".into(),
                }
                .block(block, 1)
            });
            let blocks: Vec<_> = blocks.collect();
            div()
                .w(self.width)
                .children(blocks.into_iter().map(|block| div().w_full().child(block)))
        }
    }

    /// Where the texts of these blocks are drawn.
    fn places(blocks: Vec<Block>, cx: &mut TestAppContext) -> Vec<Bounds<Pixels>> {
        places_in(500., blocks, cx)
    }

    fn places_in(width: f32, blocks: Vec<Block>, cx: &mut TestAppContext) -> Vec<Bounds<Pixels>> {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let drawn = Rc::default();
        let of = Rc::clone(&drawn);
        let (_, cx) = cx.add_window_view(move |_, _| Drawing {
            blocks,
            drawn: of,
            tables: Tables::new(),
            width: px(width),
        });
        cx.run_until_parked();
        drawn.borrow().iter().map(|drawn| drawn.bounds).collect()
    }

    /// The pieces as parts of one block.
    fn parts(pieces: Vec<Block>, columns: Option<Arc<[Column]>>) -> Vec<Block> {
        let end = pieces.len() - 1;
        let pieces = pieces.into_iter().enumerate();
        let part = |(at, block)| Block::Part {
            block: Box::new(block),
            first: at == 0,
            last: at == end,
            columns: columns.clone(),
        };
        pieces.map(part).collect()
    }

    #[test]
    fn a_document_that_is_one_long_table_has_a_usual_height() {
        let table = Block::Table {
            rows: vec![vec![rich("a")]; 10],
            header_rows: 0,
            rtl: false,
        };
        let mut blocks = parts(vec![table; 3], None);
        assert_eq!(usual_height(&blocks), Some(px(280.)));
        blocks.extend(vec![Block::Rule; 4]);
        assert_eq!(usual_height(&blocks), None);
        assert_eq!(usual_height(&[]), None);
    }

    #[gpui::test]
    fn parts_are_drawn_where_the_whole_block_would_be(cx: &mut TestAppContext) {
        let rows: Vec<Vec<Rich>> = (0..9)
            .map(|row| vec![rich(&"long ".repeat(row * 4)), rich("b"), rich("7")])
            .collect();
        let table = |rows: &[Vec<Rich>], header_rows| Block::Table {
            rows: rows.to_vec(),
            header_rows,
            rtl: false,
        };
        let after = || Block::Paragraph(rich("after"));
        let whole = places(vec![table(&rows, 1), after()], cx);
        assert_eq!(whole.len(), 28);
        let pieces = vec![
            table(&rows[..2], 1),
            table(&rows[2..7], 0),
            table(&rows[7..], 0),
        ];
        let mut pieces = parts(pieces, Some(columns_of(&rows, 1)));
        pieces.push(after());
        assert_eq!(places(pieces, cx), whole);

        // Texts that were taken apart after a line break. The first letter and what comes after it all stay in place.
        type Make = fn(&str) -> Block;
        let makes: [Make; 4] = [
            |text| Block::Paragraph(rich(text)),
            |text| Block::Code(None, text.into()),
            |text| Block::Quote(vec![Block::Code(None, text.into())]),
            |text| Block::ListItem {
                depth: 1,
                marker: Marker::Bullet,
                text: rich(text),
            },
        ];
        for make in makes {
            let whole = places(vec![make("one\ntwo\n\nfour"), after()], cx);
            let pieces = match make("") {
                // What is quoted has parts of its own.
                Block::Quote(_) => {
                    let code = |text: &str| Block::Code(None, text.into());
                    let inside = parts(vec![code("one\ntwo\n"), code("\nfour")], None);
                    let quotes = inside.into_iter().map(|block| Block::Quote(vec![block]));
                    parts(quotes.collect(), None)
                }
                _ => parts(vec![make("one\ntwo\n"), make("\nfour")], None),
            };
            let pieces = places([pieces, vec![after()]].concat(), cx);
            assert_eq!(whole.len(), 2);
            assert_eq!(pieces.len(), 3);
            assert_eq!(pieces[0].origin, whole[0].origin);
            assert_eq!(pieces[0].bottom(), pieces[1].top());
            assert_eq!(pieces[1].bottom(), whole[0].bottom());
            assert_eq!(pieces[2], whole[1]);
        }
    }

    #[gpui::test]
    fn hebrew_takes_the_rows_it_needs(cx: &mut TestAppContext) {
        let hebrew = |text: &str| Rich {
            rtl: true,
            ..rich(text)
        };
        let word = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ";
        let texts = [
            hebrew(word),
            hebrew(&format!("{word}\n\n{word}")),
            hebrew(&word.repeat(60)),
            // In an English paragraph and in a cell.
            rich(&format!("abc {}", word.repeat(60))),
        ];
        let table = Block::Table {
            rows: vec![vec![hebrew(&word.repeat(60)), rich("7")]],
            header_rows: 0,
            rtl: true,
        };
        let blocks = texts.map(Block::Paragraph).into_iter().chain([table]);
        let places = places(blocks.collect(), cx);
        let rows = |at: usize, height: f32| places[at].size.height / px(height);
        assert_eq!(rows(1, 20.), rows(0, 20.) * 3.);
        assert!(rows(2, 20.) > rows(0, 20.) * 2.);
        assert!(rows(3, 20.) >= rows(2, 20.));
        assert!(places[4].size.height > places[5].size.height);
        assert!(places.iter().all(|place| place.right() <= px(500.)));
    }

    /// An invoice as in the reports: the sums are short, and the text takes many rows.
    fn invoice(rtl: bool) -> Vec<Vec<Rich>> {
        let row = |cells: [&str; 4]| {
            let cell = |text: &str| Rich { rtl, ..rich(text) };
            cells.map(cell).to_vec()
        };
        vec![
            row(["No.", "Service", "Net", "Total"]),
            row([
                "INV-2026-00417",
                "Delivery and installation of office furniture at the head office",
                "1,250.00",
                "1,462.50",
            ]),
            row(["INV-2026-00418", "Yearly care", "98,765.43", "115,555.55"]),
        ]
    }

    #[gpui::test]
    fn a_sum_in_a_table_is_not_broken(cx: &mut TestAppContext) {
        for rtl in [false, true] {
            for width in [120., 248., 328., 388., 700.] {
                let table = Block::Table {
                    rows: invoice(rtl),
                    header_rows: 1,
                    rtl,
                };
                let places = places_in(width, vec![table], cx);
                assert_eq!(places.len(), 12);
                let one = places[0].size.height;
                for (at, place) in places.iter().enumerate() {
                    // All but the long text are in one row.
                    assert!(
                        at == 5 || at == 9 || place.size.height == one,
                        "{width} {at}"
                    );
                }
                assert!(places[5].size.height > one);
                // The first column is in view, at the side where one begins to read.
                let first = places[0];
                match rtl {
                    true => assert!(
                        (first.right() - px(width - 7.)).abs() <= px(1.),
                        "{first:?}"
                    ),
                    false => assert_eq!(first.left(), px(7.)),
                }
                let last = places[3];
                let fits = last.left() >= px(0.) && last.right() <= px(width);
                assert_eq!(fits, width > 400., "{width} {last:?}");
            }
        }
    }

    #[test]
    fn the_mouse_finds_the_letters_after_a_tab() {
        let run = |len| TextRun {
            len,
            font: gpui::font("x"),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = with_tabs(vec![run(2), run(1), run(2)], &[1, 2]);
        let lens: Vec<_> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lens, [3, 2, 2]);
        // "a\t\tbc" is drawn as "a \t \tbc".
        let places = (0..=7).map(|at| without_spaces(at, &[1, 2]));
        assert_eq!(places.collect::<Vec<_>>(), [0, 1, 1, 2, 2, 3, 4, 5]);
    }

    #[test]
    fn what_is_selected_over_parts_is_copied_as_one() {
        let paragraph = |text| Block::Paragraph(rich(text));
        let code = |text: &str| Block::Code(None, text.into());
        let mut blocks = parts(
            vec![
                paragraph("one two "),
                paragraph("three\n"),
                paragraph("four"),
            ],
            None,
        );
        blocks.extend(parts(vec![code("a\tb\n"), code("  c\n")], None));
        let all = "one two three\nfour\na    b\n  c\n";
        assert_eq!(selected_text(&blocks, ((0, 0, 0), (usize::MAX, 0, 0))), all);
        assert_eq!(text_of(&blocks, usize::MAX), all);
        assert_eq!(
            selected_text(&blocks, ((0, 0, 4), (2, 0, 2))),
            "two three\nfo"
        );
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
