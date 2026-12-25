//! Text of any length. Only the lines on the screen are laid out, and the text can be selected and copied.

use std::{ops::Range, sync::Arc};

use bex_preview::{
    Cancel,
    model::{TextDoc, TextLine, Tone},
};
use bex_ui::{ActiveTheme as _, ProgressBar, ScrollPane, Scrollbar, TERMINAL};
use gpui::{
    AnyElement, AppContext as _, Bounds, ClipboardItem, ClipboardKind, ContentMask, Context,
    CursorStyle, Font, IndentAdjustment, InteractiveElement as _, IntoElement, LineFragment,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, ScrollEvent,
    ShapedLine, SharedString, Size, StatefulInteractiveElement as _, Styled as _, TextAlign,
    TextRun, Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};

use super::{
    Stage,
    both_ways::{Marked, has_right_to_left, index_at},
    mark,
    scroll::Rows,
    word_around,
};
use crate::{syntax, words};

const PADDING_X: Pixels = px(12.);
const PADDING_Y: Pixels = px(8.);
/// Between a line that goes on and the mark that says so.
const MARK_GAP: Pixels = px(4.);
/// Tab stops, in letters.
const TAB: usize = 4;
/// More than this is not put on the clipboard: other programs would hang on it.
const MOST_COPIED: usize = 64 * 1024 * 1024;

/// Text of up to this many lines is broken at the edge if it is prose. Breaking it needs all of it, on this thread:
/// about 3 ms for the longest.
const MOST_WRAPPED: (u64, usize) = (2_000, 256 * 1024);

/// A place in the text: a line and a byte of what is drawn of it.
type At = (u64, usize);

/// A row of the last frame, for the mouse.
#[derive(Clone)]
struct Row {
    row: u64,
    line: u64,
    /// Where in the line the row starts.
    from: usize,
    /// How many bytes of it are in this row, and how many of marks were shaped before them.
    len: usize,
    lead: usize,
    shape: ShapedLine,
    /// The distance from the left edge.
    left: Pixels,
    /// The line is longer than what is drawn of it, and this says so.
    more: Option<ShapedLine>,
    /// Its end is selected too, which shows as a little more.
    through: bool,
    rtl: bool,
}

impl Row {
    fn end(&self) -> usize {
        self.from + self.len
    }

    /// With the mark, if it has one.
    fn width(&self) -> Pixels {
        let more = self.more.as_ref();
        self.shape.width() + more.map_or(px(0.), |more| more.width() + MARK_GAP)
    }

    fn mark_left(&self) -> Pixels {
        match (&self.more, self.rtl) {
            (Some(more), true) => self.left - MARK_GAP - more.width(),
            _ => self.left + self.shape.width() + MARK_GAP,
        }
    }
}

/// Where the lines are broken.
struct Wrapped {
    /// What it was made for: the width, the size of the letters, the number of lines.
    made_for: (Pixels, Pixels, u64),
    /// The line of each row, and the bytes of it.
    rows: Vec<(u64, Range<usize>)>,
}

#[derive(Default)]
pub(super) struct TextView {
    pub rows: Rows,
    drawn: Vec<Row>,
    /// `None` for code, logs and what is too long: those scroll sideways.
    wrapped: Option<Wrapped>,
    /// The widest line seen so far.
    widest: Pixels,
    /// Where the selection began and where it is now.
    selection: Option<(At, At)>,
    selecting: bool,
    doc: Option<Arc<dyn TextDoc>>,
}

impl TextView {
    pub fn select_all(&mut self) {
        if let Some(doc) = &self.doc {
            // Where the last line is may not be known yet.
            let lines = match doc.line_count() {
                (lines, true) => lines,
                _ => u64::MAX,
            };
            self.selection = Some(((0, 0), (lines, 0)));
        }
    }

    pub fn has_selection(&self) -> bool {
        self.range().is_some()
    }

    /// How wide the lines are that were seen so far, with the space at both sides. Broken lines need no more than there is.
    fn wide(&self) -> Pixels {
        match self.wrapped {
            Some(_) => px(0.),
            None => self.widest + PADDING_X * 2.,
        }
    }

    /// The part of `room` that is for the lines and not for the bar at the bottom.
    fn for_lines(&self, room: Size<Pixels>) -> Size<Pixels> {
        ScrollPane::view(room, self.wide())
    }

    fn range(&self) -> Option<(At, At)> {
        let (a, b) = self.selection?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    fn at(&mut self, position: Point<Pixels>) -> At {
        let bounds = self.rows.handle.bounds();
        let row = (position.y - bounds.top() - PADDING_Y) / self.rows.height.max(px(1.));
        let row = (self.rows.top() + f64::from(row)).max(0.).floor() as u64;
        let x = position.x - bounds.left() - self.rows.handle.offset().x;
        let found = self.drawn.iter().find(|drawn| drawn.row == row);
        match (found, &self.wrapped) {
            (Some(found), _) => {
                let x = x - found.left;
                let index = match found.lead {
                    0 => found.shape.closest_index_for_x(x),
                    lead => index_at(&found.shape, lead, found.len, x, found.rtl),
                };
                (found.line, found.from + index)
            }
            (None, Some(wrapped)) => match wrapped.rows.get(row as usize) {
                Some((line, part)) => (*line, part.start),
                None => (wrapped.made_for.2, 0),
            },
            // Below the lines that are there may be more, which nobody has seen.
            (None, None) => {
                let known = self.doc.as_ref().map(|doc| doc.line_count().0);
                (row.min(known.unwrap_or(self.rows.count)), 0)
            }
        }
    }

    /// Makes room for the rows, and says which of them are on the screen. `before` is how many there were when the same text
    /// was drawn last, and whether the last one was on the screen.
    fn settle(
        &mut self,
        doc: &dyn TextDoc,
        height: Pixels,
        room: Size<Pixels>,
        before: Option<(u64, bool)>,
    ) -> Range<u64> {
        self.rows.count = match &self.wrapped {
            Some(wrapped) => wrapped.rows.len() as u64,
            None => doc.lines_to_scroll(),
        };
        self.rows.height = height;
        self.rows.around = PADDING_Y * 2.;
        // A bar at the bottom has its place under the lines. Once there was a line that needs it, it stays.
        self.rows.view = self.for_lines(room).height;
        let mut top = self.rows.top();
        if let Some((had, at_end)) = before
            && self.rows.count != had
            && top > 0.
        {
            // It was a guess, and now more is known. The bar goes where these lines are, and whoever went to the end is
            // there. Where one can only go a part at a time, that part is what was asked for, and not all of the file.
            let to_end = at_end && doc.scrolls_to_end();
            self.rows.scroll_to(if to_end { f64::MAX } else { top });
            top = self.rows.top();
        }
        let first = top.floor() as u64;
        first..(first + self.rows.rows_visible().ceil() as u64 + 1).min(self.rows.count.max(1))
    }

    /// Which lines to ask for, of those on the screen. Nothing is looked for that was not found yet until somebody scrolls:
    /// there is a file with one line of two gigabytes.
    fn asked(&mut self, doc: &dyn TextDoc, on_screen: Range<u64>) -> Range<u64> {
        match doc.line_count() {
            (known, false) if self.rows.top() <= 0. => {
                on_screen.start..on_screen.end.min(known.max(on_screen.start + 1))
            }
            _ => on_screen,
        }
    }

    /// Finds where the lines break, or that they don't.
    fn wrap(
        &mut self,
        doc: &dyn TextDoc,
        font: &Font,
        size: Pixels,
        across: Pixels,
        window: &Window,
    ) {
        let (count, complete) = doc.line_count();
        if !complete
            || count > MOST_WRAPPED.0
            || across < px(40.)
            || doc.byte_len() > MOST_WRAPPED.1 * 4
        {
            return;
        }
        let made_for = (across, size, count);
        if self
            .wrapped
            .as_ref()
            .is_some_and(|wrapped| wrapped.made_for == made_for)
        {
            return;
        }
        let lines = doc.lines(0..count);
        if lines
            .iter()
            .flatten()
            .map(|line| line.text.len())
            .sum::<usize>()
            > MOST_WRAPPED.1
        {
            return;
        }
        // The line at the top stays there.
        let row = self.rows.top() as u64;
        let top = match &self.wrapped {
            Some(wrapped) => wrapped.rows.get(row as usize).map(|(line, _)| *line),
            // Its end was found while somebody was scrolling.
            None => (row > 0).then_some(row),
        };
        let mut wrapper = window.text_system().line_wrapper(font.clone(), size);
        let mut rows = Vec::with_capacity(lines.len());
        for (line, text) in (0..count).zip(&lines) {
            let Some(text) = text else {
                // Not read yet. It is one row until then.
                self.wrapped = None;
                return;
            };
            let (text, _) = drawn(text);
            let mut from = 0;
            let fragments = [LineFragment::text(&text)];
            for end in wrapper.wrap_line(&fragments, across, IndentAdjustment::NoIndent) {
                if end.ix > from && text.is_char_boundary(end.ix) {
                    rows.push((line, from..end.ix));
                    from = end.ix;
                }
            }
            rows.push((line, from..text.len()));
        }
        self.wrapped = Some(Wrapped { made_for, rows });
        if let (Some(line), Some(wrapped)) = (top, &self.wrapped) {
            let row = wrapped.rows.partition_point(|(other, _)| *other < line);
            self.rows.count = wrapped.rows.len() as u64;
            self.rows.scroll_to(row as f64);
        }
    }
}

/// The line as it is drawn: with spaces for tabs, and nothing that would draw a box.
fn drawn(line: &TextLine) -> (SharedString, Vec<(usize, Tone)>) {
    let plain = !line.text.contains(|c: char| c == '\t' || c.is_control());
    let mut runs = Vec::new();
    let mut add = |len: usize, tone: Tone| {
        if len > 0 {
            runs.push((len, tone));
        }
    };
    if plain {
        let mut at = 0;
        for (range, tone) in line.spans.iter() {
            let (start, end) = (range.start as usize, range.end as usize);
            // A span that does not fit the text would make GPUI panic.
            if start < at
                || !line.text.is_char_boundary(start)
                || !line.text.is_char_boundary(end)
                || end > line.text.len()
            {
                continue;
            }
            add(start - at, Tone::Plain);
            add(end - start, *tone);
            at = end;
        }
        add(line.text.len() - at, Tone::Plain);
        return (line.text.clone().into(), runs);
    }
    let (mut text, mut column) = (String::with_capacity(line.text.len() + 16), 0);
    let mut spans = line.spans.iter().peekable();
    let (mut run, mut tone) = (0, Tone::Plain);
    for (at, letter) in line.text.char_indices() {
        while spans
            .peek()
            .is_some_and(|(range, _)| range.end as usize <= at)
        {
            spans.next();
        }
        let now = spans
            .peek()
            .filter(|(range, _)| range.start as usize <= at)
            .map_or(Tone::Plain, |(_, tone)| *tone);
        if now != tone {
            add(std::mem::take(&mut run), tone);
            tone = now;
        }
        let before = text.len();
        match letter {
            '\t' => {
                let spaces = TAB - column % TAB;
                text.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            letter if letter.is_control() => {
                text.push('\u{FFFD}');
                column += 1;
            }
            letter => {
                text.push(letter);
                column += 1;
            }
        }
        run += text.len() - before;
    }
    add(run, tone);
    (text.into(), runs)
}

/// The colours of a part of a line.
fn cut(runs: &[(usize, Tone)], part: &Range<usize>) -> Vec<(usize, Tone)> {
    let mut at = 0;
    let mut kept = Vec::new();
    for (len, tone) in runs {
        let end = at + len;
        let both = at.max(part.start)..end.min(part.end);
        if both.start < both.end {
            kept.push((both.len(), *tone));
        }
        at = end;
    }
    kept
}

/// Draws the text in a place as large as `room`.
pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn TextDoc>,
    room: Size<Pixels>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let style = TERMINAL.scaled(theme.fonts.scale * stage.zoom_now(cx));
    let font: Font = theme.fonts.mono.clone();
    let (count, complete) = doc.line_count();
    let prose = {
        let item = stage.previews.read(cx).item();
        item.is_some_and(|item| words::is_prose(&item.entry))
    };
    let leads = stage.leads(cx);
    let across = room.width - PADDING_X * 2.;
    let view = &mut stage.text;
    let same = view.doc.as_ref().is_some_and(|old| Arc::ptr_eq(old, &doc));
    let before = same.then(|| (view.rows.count, view.rows.is_at_end()));
    view.doc = Some(doc.clone());
    if prose {
        view.wrap(doc.as_ref(), &font, style.size, across, window);
    }
    let visible = view.settle(doc.as_ref(), style.line_height, room, before);
    let top = view.rows.top();
    let parts: Vec<(u64, u64, Option<Range<usize>>)> = match &view.wrapped {
        Some(wrapped) => visible
            .filter_map(|row| {
                let (line, part) = wrapped.rows.get(row as usize)?;
                Some((row, *line, Some(part.clone())))
            })
            .collect(),
        None => visible.map(|row| (row, row, None)).collect(),
    };
    let from = parts.first().map_or(0, |part| part.1);
    let wanted = from..parts.last().map_or(1, |part| part.1 + 1);
    let asked = view.asked(doc.as_ref(), wanted.clone());
    let last = asked.end.saturating_sub(1);
    if leads {
        stage.previews.update(cx, |previews, _| {
            if let Some(session) = previews.session() {
                // All of what is broken into rows.
                let small = prose && complete && count <= MOST_WRAPPED.0;
                session.show_lines(if small { 0..count.max(1) } else { asked });
            }
        });
    }
    // Somebody scrolled past what was counted: nothing shows until the lines there are found, and that can take a while.
    let is_far = leads && doc.may_come(last);
    let lines = doc.lines(wanted);
    let view = &mut stage.text;
    view.drawn.clear();
    let selection = view.range();
    let highlight = theme.colors.system_accent_color.opacity(0.35);
    for (row, number, part) in parts {
        let Some(Some(line)) = lines.get((number - from) as usize) else {
            continue;
        };
        let (whole, mut runs) = drawn(line);
        let mut text = whole.clone();
        let part = part.unwrap_or(0..text.len());
        let goes_on = line.cut && part.end == text.len();
        if part.len() < text.len() {
            // The text changed since it was broken.
            let Some(piece) = text.get(part.clone()) else {
                continue;
            };
            runs = cut(&runs, &part);
            text = piece.to_string().into();
        }
        // From where to where the selection goes in this row. Past its end is the end of the line, or the next row of it.
        let selected = selection.map(|(from, to)| {
            let place = |at: At, line_before: usize, line_after: usize| match at.0.cmp(&number) {
                std::cmp::Ordering::Less => line_before,
                std::cmp::Ordering::Equal => at.1.saturating_sub(part.start),
                std::cmp::Ordering::Greater => line_after,
            };
            place(from, 0, usize::MAX)..place(to, 0, usize::MAX)
        });
        let selected = selected.filter(|part| part.start < part.end);
        let runs: Vec<TextRun> = runs
            .into_iter()
            .map(|(len, tone)| TextRun {
                len,
                font: font.clone(),
                color: syntax::color(tone, theme.mode, &theme.colors),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let through = selected
            .as_ref()
            .is_some_and(|part| part.start <= text.len() && part.end > text.len());
        let selected = selected.map(|part| part.start.min(text.len())..part.end.min(text.len()));
        let runs = match selected.filter(|part| text.get(part.clone()).is_some()) {
            Some(part) => mark(runs, part, highlight),
            None => runs,
        };
        // A row that is only a part of a line looks like that part of it, whatever letter it begins with.
        let (text, runs, lead, len) = if part.len() < whole.len() && has_right_to_left(&whole) {
            let row = Marked::cut(&whole, &part, &runs, line.rtl);
            (row.text, row.runs, row.lead, row.len)
        } else {
            let len = text.len();
            (text, runs, 0, len)
        };
        let shape = window
            .text_system()
            .shape_line(text, style.size, &runs, None);
        // Its own colour and ground: three dots of the file look different.
        let more = goes_on.then(|| {
            let run = TextRun {
                len: "\u{2026}".len(),
                font: font.clone(),
                color: theme.colors.accent_text_fill_color_primary,
                background_color: Some(theme.colors.subtle_fill_color_secondary),
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line("\u{2026}".into(), style.size, &[run], None)
        });
        let row = Row {
            row,
            line: number,
            from: part.start,
            len,
            lead,
            shape,
            left: PADDING_X,
            more,
            through,
            rtl: line.rtl,
        };
        view.widest = view.widest.max(row.width());
        view.drawn.push(row);
    }
    let left = view.for_lines(room).height;
    if left != view.rows.view {
        // One of these is the first line that needs the bar, which takes the place of the last one.
        if view.rows.is_at_end() {
            view.rows.view = left;
            view.rows.scroll_to(f64::MAX);
        }
        return render(stage, doc, room, window, cx);
    }
    // Hebrew and Arabic start at the right, which is known when all of them are laid out.
    let edge = across.max(view.widest);
    for row in view.drawn.iter_mut().filter(|row| row.rtl) {
        row.left += (edge - row.shape.width()).max(px(0.));
    }
    let lines = view.drawn.clone();
    let offset = view.rows.handle.offset().x;
    let line_height = style.line_height;
    let painted = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for row in &lines {
                    let y = (row.row as f64 - top) * f64::from(line_height.as_f32());
                    let origin = window.pixel_snap_point(point(
                        bounds.left() + offset + row.left,
                        bounds.top() + PADDING_Y + px(y as f32),
                    ));
                    if row.through {
                        let wide = px(5.);
                        let left = if row.rtl { -wide } else { row.shape.width() };
                        window.paint_quad(fill(
                            Bounds::new(origin + point(left, px(0.)), size(wide, line_height)),
                            highlight,
                        ));
                    }
                    let shape = &row.shape;
                    shape
                        .paint_background(origin, line_height, TextAlign::Left, None, window, cx)
                        .ok();
                    shape
                        .paint(origin, line_height, TextAlign::Left, None, window, cx)
                        .ok();
                    if let Some(more) = &row.more {
                        let at = window.pixel_snap_point(point(
                            bounds.left() + offset + row.mark_left(),
                            origin.y,
                        ));
                        more.paint_background(at, line_height, TextAlign::Left, None, window, cx)
                            .ok();
                        more.paint(at, line_height, TextAlign::Left, None, window, cx)
                            .ok();
                    }
                }
            });
        },
    )
    .absolute()
    .inset_0();
    let space = view.rows.space() + PADDING_Y * 2.;
    let wide = view.wide();
    let handle = view.rows.handle.clone();
    let content =
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("text")
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&handle)
                    .child(div().w(wide).h(space)),
            )
            .child(painted)
            .when(is_far, |content| {
                content.child(div().absolute().top_0().left_0().right_0().child(
                    ProgressBar::waiting(stage.id("loading"), "Loading the preview"),
                ))
            })
            .child(
                div()
                    .id("text-mouse")
                    .absolute()
                    .inset_0()
                    .cursor(CursorStyle::IBeam)
                    .on_scroll(cx.listener(wheel))
                    .on_mouse_down(MouseButton::Left, cx.listener(press))
                    .on_mouse_move(cx.listener(drag))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|stage, _, _, _| stage.text.selecting = false),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|stage, _, _, _| stage.text.selecting = false),
                    ),
            );
    ScrollPane::new(content, Scrollbar::vertical(stage.id("scroll"), &handle))
        .across(
            Scrollbar::horizontal(stage.id("scroll_across"), &handle),
            wide,
        )
        .into_any_element()
}

/// The space for the scroll bar is lower than a very long text. Then the wheel would run through a thousand lines.
fn wheel(stage: &mut Stage, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Stage>) {
    if stage.text.rows.is_squeezed() && !event.modifiers.modified() {
        let rows = &mut stage.text.rows;
        let view = rows.handle.bounds().size;
        let distance = event.delta.pixel_delta(window.line_height(), view).y;
        let distance = distance / rows.height.max(px(1.));
        rows.scroll_by(f64::from(-distance));
        cx.stop_propagation();
        cx.notify();
    }
}

fn press(stage: &mut Stage, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Stage>) {
    let at = stage.text.at(event.position);
    let text = &mut stage.text;
    text.selecting = true;
    text.selection = match (event.click_count, text.selection) {
        (1, Some((from, _))) if event.modifiers.shift => Some((from, at)),
        (1, _) => Some((at, at)),
        (2, _) => word_at(text, at),
        _ => Some(((at.0, 0), (at.0 + 1, 0))),
    };
    if event.click_count > 1 {
        text.selecting = false;
    }
    cx.notify();
}

fn word_at(text: &TextView, at: At) -> Option<(At, At)> {
    let on = |row: &&Row| row.line == at.0 && (row.from..=row.end()).contains(&at.1);
    let row = text.drawn.iter().find(on)?;
    let line = row.shape.text.get(row.lead..row.lead + row.len)?;
    let found = word_around(line, (at.1 - row.from).min(line.len()));
    Some(((at.0, row.from + found.start), (at.0, row.from + found.end)))
}

fn drag(stage: &mut Stage, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Stage>) {
    if !stage.text.selecting || event.pressed_button != Some(MouseButton::Left) {
        return;
    }
    let bounds = stage.text.rows.handle.bounds();
    if event.position.y < bounds.top() {
        stage.text.rows.scroll_by(-1.);
    } else if event.position.y > bounds.bottom() {
        stage.text.rows.scroll_by(1.);
    }
    let at = stage.text.at(event.position);
    if let Some((_, to)) = &mut stage.text.selection {
        *to = at;
    }
    cx.notify();
}

/// Copies the selection. A long one has to be read from the file first, so that happens on another thread.
pub(super) fn copy(stage: &mut Stage, cx: &mut Context<Stage>) {
    let (Some((from, to)), Some(doc)) = (stage.text.range(), stage.text.doc.clone()) else {
        return;
    };
    let text = cx.background_spawn(async move { collect(doc.as_ref(), from, to) });
    cx.spawn(async move |_, cx| {
        let text = text.await;
        cx.update(|cx| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text))
        });
    })
    .detach();
}

fn collect(doc: &dyn TextDoc, from: At, to: At) -> String {
    const PART: u64 = 2_000;
    let cancel = Cancel::new();
    let end = |doc: &dyn TextDoc| match doc.line_count() {
        (lines, true) => lines.min(to.0.saturating_add(1)),
        // The lines up to there are found on the way.
        _ => to.0.saturating_add(1),
    };
    let mut text = String::new();
    let mut at = from.0;
    while at < end(doc) && text.len() < MOST_COPIED {
        let part = at..(at + PART).min(end(doc));
        if doc.wants(part.clone()) && doc.fetch(part.clone(), &cancel).is_err() {
            break;
        }
        for (number, line) in part.clone().zip(doc.lines(part.clone())) {
            let Some(line) = line else { continue };
            let (drawn_text, _) = drawn(&line);
            let start = if number == from.0 { from.1 } else { 0 };
            let stop = if number == to.0 {
                to.1
            } else {
                drawn_text.len()
            };
            let whole = start == 0 && stop >= drawn_text.len();
            // With its tabs, if it is all of the line.
            let piece = if whole {
                Some(line.text.as_ref())
            } else {
                drawn_text.get(start..stop.min(drawn_text.len()))
            };
            text.push_str(piece.unwrap_or_default());
            // The selection goes past the end of a line that is longer than what is drawn of it.
            if line.cut && number < to.0 {
                let most = MOST_COPIED.saturating_sub(text.len());
                if let Ok(Some(all)) = doc.whole_line(number, most, &cancel) {
                    let known = line.text.chars().count();
                    text.extend(all.chars().skip(known));
                }
            }
            if text.len() >= MOST_COPIED {
                break;
            }
            if number < to.0 {
                text.push_str("\r\n");
            }
        }
        at = part.end;
    }
    text
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use bex_preview::{ByteSource, Fail, Reach, text::TextFile};

    use super::*;

    fn line(text: &str, spans: &[(std::ops::Range<u32>, Tone)]) -> TextLine {
        TextLine {
            text: text.into(),
            spans: spans.into(),
            rtl: false,
            cut: false,
        }
    }

    #[test]
    fn tabs_become_spaces_and_colours_follow() {
        let (text, runs) = drawn(&line("\tif x\ty", &[(1..3, Tone::Keyword)]));
        assert_eq!(text, "    if x    y");
        assert_eq!(runs[0], (4, Tone::Plain));
        assert_eq!(runs[1], (2, Tone::Keyword));
        assert_eq!(runs.iter().map(|run| run.0).sum::<usize>(), text.len());
    }

    /// Shows ten letters of each line.
    struct Lines(Vec<&'static str>);

    impl TextDoc for Lines {
        fn line_count(&self) -> (u64, bool) {
            (self.0.len() as u64, true)
        }

        fn lines(&self, range: Range<u64>) -> Vec<Option<TextLine>> {
            let all = self.0[range.start as usize..range.end as usize].iter();
            all.map(|all| {
                let start: String = all.chars().take(10).collect();
                let cut = start.len() < all.len();
                Some(TextLine {
                    cut,
                    ..line(&start, &[])
                })
            })
            .collect()
        }

        fn whole_line(&self, line: u64, _: usize, _: &Cancel) -> Result<Option<String>, Fail> {
            Ok(Some(self.0[line as usize].to_owned()))
        }

        fn fetch(&self, _: Range<u64>, _: &Cancel) -> Result<(), Fail> {
            Ok(())
        }

        fn encoding(&self) -> Arc<str> {
            "UTF-8".into()
        }

        fn byte_len(&self) -> usize {
            0
        }
    }

    #[test]
    fn a_long_line_is_copied_whole() {
        let doc = Lines(vec!["first", "abcdef\tghijkl\tmnop", "last"]);
        assert!(doc.lines(1..2)[0].as_ref().unwrap().cut);
        let all = collect(&doc, (0, 0), (3, 0));
        assert_eq!(all, "first\r\nabcdef\tghijkl\tmnop\r\nlast\r\n");
        // From the middle of a line on. What is on the screen is as it is there, with a space for the tab.
        let rest = collect(&doc, (1, 3), (2, 2));
        assert_eq!(rest, "def  ghijkl\tmnop\r\nla");
        // Up to somewhere in it: that and no more.
        assert_eq!(collect(&doc, (1, 0), (1, 4)), "abcd");
    }

    /// As a file that is counted as far as somebody looks.
    struct Growing(std::sync::atomic::AtomicU64);

    impl TextDoc for Growing {
        fn line_count(&self) -> (u64, bool) {
            let known = self.0.load(std::sync::atomic::Ordering::Relaxed);
            (known, known == 5_000)
        }

        fn lines(&self, range: Range<u64>) -> Vec<Option<TextLine>> {
            let known = self.line_count().0;
            let there = range.start..range.end.min(known);
            there.map(|n| Some(line(&n.to_string(), &[]))).collect()
        }

        fn wants(&self, range: Range<u64>) -> bool {
            let (known, complete) = self.line_count();
            !complete && range.end > known
        }

        fn fetch(&self, range: Range<u64>, _: &Cancel) -> Result<(), Fail> {
            let to = range.end.min(5_000);
            self.0.store(to, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }

        fn encoding(&self) -> Arc<str> {
            "UTF-8".into()
        }

        fn byte_len(&self) -> usize {
            0
        }
    }

    #[test]
    fn all_is_copied_of_what_was_not_counted_yet() {
        let mut view = TextView {
            doc: Some(Arc::new(Growing(10.into()))),
            ..Default::default()
        };
        view.select_all();
        let (from, to) = view.range().unwrap();
        let all = collect(view.doc.as_deref().unwrap(), from, to);
        assert_eq!(all.lines().count(), 5_000);
        assert!(all.ends_with("4999\r\n"));
    }

    /// A file of nothing but `x` and the line ends at these places. Counts what is read.
    struct Made {
        len: u64,
        ends: Vec<u64>,
        reach: Reach,
        read: AtomicU64,
    }

    impl ByteSource for Made {
        fn len(&self) -> u64 {
            self.len
        }

        fn local_path(&self) -> Option<&std::path::Path> {
            None
        }

        fn read_at(&self, at: u64, buf: &mut [u8], _: &Cancel) -> std::io::Result<usize> {
            let count = (buf.len() as u64).min(self.len.saturating_sub(at));
            buf[..count as usize].fill(b'x');
            let first = self.ends.partition_point(|end| *end < at);
            for end in self.ends[first..]
                .iter()
                .take_while(|end| **end < at + count)
            {
                buf[(end - at) as usize] = b'\n';
            }
            self.read.fetch_add(count, Relaxed);
            Ok(count as usize)
        }

        fn reach(&self) -> Reach {
            self.reach
        }
    }

    /// A view on such a file, 40 lines high, as somebody sees it who has just selected it.
    struct Looking {
        source: Arc<Made>,
        file: TextFile,
        view: TextView,
        drawn: bool,
    }

    const MB: u64 = 1 << 20;

    impl Looking {
        fn at(reach: Reach, lengths: impl IntoIterator<Item = u64>) -> Self {
            let mut len = 0;
            let lengths = lengths.into_iter();
            let ends = lengths.map(|line| {
                len += line;
                len - 1
            });
            let ends = ends.collect();
            let source = Arc::new(Made {
                len,
                ends,
                reach,
                read: 0.into(),
            });
            let head = source.read_up_to(0, 64 << 10, &Cancel::new()).unwrap();
            let file = TextFile::new(source.clone(), &head, None);
            file.count_first(&Cancel::new(), || {}).unwrap();
            let mut looking = Self {
                source,
                file,
                view: TextView::default(),
                drawn: false,
            };
            looking.draw();
            looking
        }

        /// Draws and reads what is asked for, until nothing is.
        fn draw(&mut self) {
            for _ in 0..200 {
                let before =
                    (self.drawn).then(|| (self.view.rows.count, self.view.rows.is_at_end()));
                let room = size(px(600.), px(800.));
                let visible = self.view.settle(&self.file, px(20.), room, before);
                self.drawn = true;
                let asked = self.view.asked(&self.file, visible);
                if !self.file.wants(asked.clone()) {
                    return;
                }
                self.file.fetch(asked, &Cancel::new()).unwrap();
            }
            panic!("asks for ever");
        }

        fn press_end(&mut self) {
            self.view.rows.scroll_to(f64::MAX);
            self.draw();
        }

        fn read(&self) -> u64 {
            self.source.read.load(Relaxed)
        }

        /// Whether the end of the file is what is on the screen, and all its lines are known.
        fn is_at_the_end(&mut self) -> bool {
            let lines = self.source.ends.len() as u64;
            let fits = self.view.rows.rows_visible() > lines as f64;
            self.file.line_count() == (lines, true)
                && self.view.rows.count == lines
                && (fits || self.view.rows.is_at_end())
        }
    }

    /// The bar is as long as a guess says. Whatever that was, the last line is one that can be got to.
    #[test]
    fn the_end_of_every_text_can_be_reached() {
        // Long lines and two short ones after them, and one very long line before many.
        let export = || (0..320).map(|n| 50_000 + n % 7 * 900).chain([21, 23]);
        let dump = || [18 * MB].into_iter().chain((0..1000).map(|_| 26));
        let head = || [2, 18 * MB].into_iter().chain((0..1000).map(|_| 26));
        let few = || (0..5).map(|_| 6 * MB);
        for reach in [Reach::Local, Reach::Share] {
            let texts: [Vec<u64>; 5] = [
                export()
                    .chain((0..60).map(|_| 50_000))
                    .chain([21, 23])
                    .collect(),
                dump().collect(),
                head().collect(),
                few().collect(),
                export().collect(),
            ];
            for (n, lengths) in texts.into_iter().enumerate() {
                let mut looking = Looking::at(reach, lengths);
                looking.press_end();
                assert!(looking.is_at_the_end(), "{reach:?} {n}");
            }
        }
        // Lines of many lengths, so that anything can be left after the last step.
        for (reach, size) in [(Reach::Share, 200_000), (Reach::Local, 17 * MB)] {
            for (long, turn) in [100, 1000, 5000, 20_000, 50_000]
                .into_iter()
                .flat_map(|long| (0..40).map(move |turn| (long, turn)))
            {
                let (mut lengths, mut len) = (Vec::new(), 0);
                while len < size + turn * 7919 {
                    lengths.push(long / 2 + (lengths.len() as u64 * 7907 + turn * 31) % long);
                    len += lengths[lengths.len() - 1];
                }
                let mut looking = Looking::at(reach, lengths);
                looking.press_end();
                assert!(looking.is_at_the_end(), "{reach:?} {long} {turn}");
            }
        }
    }

    /// Not by looking at its start, but with the first turn of the wheel.
    #[test]
    fn a_file_of_one_line_is_not_read_to_its_end_by_itself() {
        for (reach, most) in [
            (Reach::Local, 18 * MB),
            (Reach::Share, 2 * MB),
            (Reach::Remote, 2 * MB),
        ] {
            for start in [None, Some(2)] {
                let lengths = start.into_iter().chain([100 * MB, 30, 30, 30]);
                let mut looking = Looking::at(reach, lengths);
                assert!(looking.read() <= most, "{reach:?} {}", looking.read());
                assert!(
                    looking.view.rows.count > 40,
                    "there is more, and one can scroll"
                );
                assert_eq!(looking.file.about_lines(), None, "nobody can say");
                looking.view.rows.scroll_by(3.);
                looking.draw();
                assert!(looking.file.line_count().1, "{reach:?}");
            }
        }
    }

    /// In S3, whoever goes to the end gets a part of the file and not all of it.
    #[test]
    fn far_away_the_end_is_reached_in_parts() {
        let mut looking = Looking::at(Reach::Remote, (0..400_000).map(|_| 100));
        assert!(looking.read() < MB);
        for turn in 1..20 {
            looking.press_end();
            let read = looking.read();
            assert!(read < turn * 5 * MB, "{turn} {read}");
            if looking.file.line_count().1 {
                break;
            }
        }
        looking.press_end();
        assert!(looking.is_at_the_end());
    }

    #[test]
    fn a_part_of_a_line_keeps_its_colours() {
        let runs = [(4, Tone::Plain), (2, Tone::Keyword), (5, Tone::Plain)];
        let part = cut(&runs, &(3..8));
        assert_eq!(
            part,
            [(1, Tone::Plain), (2, Tone::Keyword), (2, Tone::Plain)]
        );
    }

    #[test]
    fn spans_outside_the_text_are_left_out() {
        let odd = line(
            "\u{5e9}\u{5dc}",
            &[(1..2, Tone::Keyword), (0..90, Tone::String)],
        );
        let (text, runs) = drawn(&odd);
        assert_eq!(runs.iter().map(|run| run.0).sum::<usize>(), text.len());
    }
}
