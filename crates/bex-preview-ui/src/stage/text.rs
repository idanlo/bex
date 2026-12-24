//! Text of any length. Only the lines on the screen are laid out, and the text can be selected and copied.

use std::sync::Arc;

use bex_preview::{
    Cancel,
    model::{TextDoc, TextLine, Tone},
};
use bex_ui::{ActiveTheme as _, Scrollbar, TERMINAL};
use gpui::{
    AnyElement, AppContext as _, Bounds, ClipboardItem, ClipboardKind, ContentMask, Context,
    CursorStyle, Font, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Point, ScrollEvent, ShapedLine, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextAlign, TextRun, Window, canvas, div, fill,
    point, px, size,
};

use super::{Stage, scroll::Rows};
use crate::syntax;

const PADDING_X: Pixels = px(12.);
const PADDING_Y: Pixels = px(8.);
/// Tab stops, in letters.
const TAB: usize = 4;
/// More than this is not put on the clipboard: other programs would hang on it.
const MOST_COPIED: usize = 64 * 1024 * 1024;

/// A place in the text: a line and a byte of what is drawn of it.
type At = (u64, usize);

#[derive(Default)]
pub(super) struct TextView {
    pub rows: Rows,
    /// The lines of the last frame, for the mouse. With the distance from the left edge.
    drawn: Vec<(u64, ShapedLine, Pixels)>,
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
            let (lines, _) = doc.line_count();
            self.selection = Some(((0, 0), (lines, 0)));
        }
    }

    /// The text that was shown last.
    pub fn doc(&self) -> Option<Arc<dyn TextDoc>> {
        self.doc.clone()
    }

    pub fn has_selection(&self) -> bool {
        self.range().is_some()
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
        match self.drawn.iter().find(|(line, ..)| *line == row) {
            Some((_, line, left)) => (row, line.closest_index_for_x(x - *left)),
            None => (row.min(self.rows.count), 0),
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

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn TextDoc>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let style = TERMINAL.scaled(theme.fonts.scale * stage.zoom_now(cx));
    let (count, complete) = doc.line_count();
    let view = &mut stage.text;
    view.doc = Some(doc.clone());
    view.rows.count = count;
    view.rows.height = style.line_height;
    let top = view.rows.top();
    let many = match view.rows.rows_visible() {
        // Not measured yet.
        rows if rows < 1. => 60.,
        rows => rows,
    };
    let first = top.floor() as u64;
    let visible = first..(first + many.ceil() as u64 + 1).min(count.max(1));
    if stage.leads(cx) {
        stage.previews.update(cx, |previews, _| {
            if let Some(session) = previews.session() {
                session.show_lines(visible.clone());
            }
        });
    }
    let font: Font = theme.fonts.mono.clone();
    let lines = doc.lines(visible.clone());
    let view = &mut stage.text;
    let across = view.rows.handle.bounds().size.width - PADDING_X * 2.;
    view.drawn.clear();
    for (number, line) in visible.clone().zip(lines) {
        let Some(line) = line else { continue };
        let (text, runs) = drawn(&line);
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
        let line_shape = window
            .text_system()
            .shape_line(text, style.size, &runs, None);
        view.widest = view.widest.max(line_shape.width());
        // Hebrew and Arabic start at the right.
        let left = match line.rtl {
            true => (across.max(view.widest) - line_shape.width()).max(px(0.)),
            false => px(0.),
        };
        view.drawn.push((number, line_shape, PADDING_X + left));
    }
    let selection = view.range();
    let lines = view.drawn.clone();
    let offset = view.rows.handle.offset().x;
    let highlight = theme.colors.system_accent_color.opacity(0.35);
    let line_height = style.line_height;
    let painted = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for (number, line, left) in &lines {
                    let y = (*number as f64 - top) * f64::from(line_height.as_f32());
                    let origin = window.pixel_snap_point(point(
                        bounds.left() + offset + *left,
                        bounds.top() + PADDING_Y + px(y as f32),
                    ));
                    if let Some((from, to)) = selection
                        && (from.0..=to.0).contains(number)
                    {
                        let start = if from.0 == *number {
                            line.x_for_index(from.1)
                        } else {
                            px(0.)
                        };
                        // The end of the line is selected too: that shows as a little more.
                        let end = if to.0 == *number {
                            line.x_for_index(to.1)
                        } else {
                            line.width() + px(5.)
                        };
                        let (start, end) = (start.min(end), start.max(end));
                        window.paint_quad(fill(
                            Bounds::new(
                                origin + point(start, px(0.)),
                                size(end - start, line_height),
                            ),
                            highlight,
                        ));
                    }
                    line.paint(origin, line_height, TextAlign::Left, None, window, cx)
                        .ok();
                }
            });
        },
    )
    .absolute()
    .inset_0();
    let space = view.rows.space() + PADDING_Y * 2.;
    let wide = view.widest + PADDING_X * 2.;
    let handle = view.rows.handle.clone();
    let _ = complete;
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
        )
        .child(Scrollbar::vertical(stage.id("scroll"), &handle))
        .child(Scrollbar::horizontal(stage.id("scroll_across"), &handle))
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
    let (_, line, _) = text.drawn.iter().find(|(line, ..)| *line == at.0)?;
    let line: &str = &line.text;
    let is_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let index = at.1.min(line.len());
    let before: usize = line[..index]
        .chars()
        .rev()
        .take_while(is_word)
        .map(char::len_utf8)
        .sum();
    let after: usize = line[index..]
        .chars()
        .take_while(is_word)
        .map(char::len_utf8)
        .sum();
    Some(((at.0, index - before), (at.0, index + after)))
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
    let end = (to.0 + 1).min(doc.line_count().0);
    let mut text = String::new();
    let mut at = from.0;
    while at < end && text.len() < MOST_COPIED {
        let part = at..(at + PART).min(end);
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
        assert_eq!(text, "    if x    y".replace("if x    y", "if x    y"));
        assert_eq!(runs[0], (4, Tone::Plain));
        assert_eq!(runs[1], (2, Tone::Keyword));
        assert_eq!(runs.iter().map(|run| run.0).sum::<usize>(), text.len());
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
