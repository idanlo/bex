//! A place for a text of many lines that can be edited: a whole file, up to some megabytes.

mod breaks;
mod document;
mod row;

pub use document::TextDocument;

use std::{ops::Range, time::Duration};

use gpui::{
    AccessibleAction, Action, AnyElement, App, Bounds, ClipboardItem, ClipboardKind, ContentMask,
    Context, CursorStyle, DispatchPhase, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollEvent,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TextAlign, UTF16Selection, Window, accesskit::ActionData, canvas, container_query, div, fill,
    point, prelude::FluentBuilder as _, px, size,
};

use super::text_field::{BLINK_FOR, CaretStep, EditText, TextMenu, TextMenuPlace, open_text_menu};
use crate::{ActiveTheme as _, ControlExt as _, ScrollPane, ScrollRows, Scrollbar, TERMINAL};
use breaks::Breaks;
use document::{Edit, for_clipboard};
use row::{Look, Row};

const PADDING_X: Pixels = px(12.);
const PADDING_Y: Pixels = px(8.);
const CARET_WIDTH: Pixels = px(1.);
/// How much wider a row looks selected whose line end is selected too.
const LINE_END: Pixels = px(5.);
/// A row is never narrower than this, however narrow the pane is.
const NARROWEST: Pixels = px(40.);

/// How often the text goes on while something is selected with the pointer above or below it.
const DRAG_STEP: Duration = Duration::from_millis(40);

/// An accessibility tool gets a text up to this size as a whole, and of a longer one what is on the screen: it is handed over
/// with every frame.
const MOST_TOLD: usize = 16 * 1024;

/// The first is for the keys of every text field, the second for those that only make sense with more than one line.
const KEY_CONTEXT: &str = "TextField TextArea";

/// Where a caret can go between lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineStep {
    /// To the row above, as near to where it was as that one has a letter.
    Up,
    /// To the row below.
    Down,
    /// Up by what fits on the screen.
    PageUp,
    /// Down by what fits on the screen.
    PageDown,
    /// To the start of the row.
    LineStart,
    /// To the end of the row.
    LineEnd,
}

/// What the keys do in a [`TextArea`] besides [`EditText`].
#[derive(Clone, Copy, Debug, PartialEq, Action)]
#[action(namespace = text, no_json)]
pub enum EditLines {
    /// Moves the caret.
    Move(LineStep),
    /// Moves the caret and selects what it passes.
    Select(LineStep),
    /// Begins a new line.
    NewLine,
    /// Puts a tab at the caret.
    Tab,
}

/// What a [`TextArea`] tells its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAreaEvent {
    /// [`TextArea::is_changed`] is another one than before. Typing on in a text that has changes says nothing.
    Changed,
    /// A text was to be pasted that is too long.
    TooLong,
}

/// A text of many lines that can be edited.
///
/// It is an entity that is made for one [`TextDocument`] and fills its parent. Only the rows on the screen are laid out. The line
/// ends of the text stay as they are, also when they are mixed, and a new line gets that of its neighbours.
///
/// The keys are in the key context `TextField`, as for a [`TextField`](crate::TextField), and in `TextArea` for
/// [`EditLines`].
pub struct TextArea {
    id: SharedString,
    name: SharedString,
    document: TextDocument,
    /// What [`TextArea::is_changed`] was when the owner was told last.
    told: bool,
    read_only: bool,
    zoom: f32,
    wraps: bool,
    breaks: Breaks,
    look: Look,
    /// The width and the size of the letters that the rows were broken for.
    broken_for: Option<(Pixels, Pixels)>,
    rows: ScrollRows,
    drawn: Vec<Row>,
    /// The widest row seen so far.
    widest: Pixels,
    /// The width of the rows, without the space beside them.
    across: Pixels,
    /// The place to begin at: a line, a byte of it, and how much of its row is above the edge.
    begins: Option<(usize, usize, f64)>,
    /// The caret moved, and has to be on the screen.
    reveals: bool,
    /// Where the caret was before it went up or down through shorter rows.
    goal: Option<Pixels>,
    focus_handle: FocusHandle,
    selecting: Option<Selecting>,
    caret_on: bool,
    blink: Option<Task<()>>,
    _focus: [Subscription; 2],
}

/// A selection that is being made with the pointer.
struct Selecting {
    /// What was hit first: a place, a word or a line.
    start: Range<usize>,
    by_words: bool,
    pointer: Point<Pixels>,
    /// Goes on while the pointer is outside.
    _goes_on: Option<Task<()>>,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl TextArea {
    /// A place for this text. `id` is its automation id and `name` what an accessibility tool calls it. `wraps`: lines go on
    /// in the next row where the room ends; otherwise only very long ones do.
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        document: TextDocument,
        wraps: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_index(0).tab_stop(true);
        let focused = cx.on_focus(&focus_handle, window, |this, _, cx| this.show_caret(cx));
        let blurred = cx.on_blur(&focus_handle, window, |this, _, cx| {
            this.blink = None;
            this.selecting = None;
            this.document.unmark();
            cx.notify();
        });
        let look = Look {
            font: cx.theme().fonts.mono.clone(),
            size: TERMINAL.size,
            color: cx.theme().colors.text_fill_color_primary,
        };
        Self {
            id: id.into(),
            name: name.into(),
            document,
            told: false,
            read_only: false,
            zoom: 1.,
            wraps,
            breaks: Breaks::new(0., wraps, |_| 1.),
            look,
            broken_for: None,
            rows: ScrollRows::default(),
            drawn: Vec::new(),
            widest: px(0.),
            across: px(0.),
            begins: None,
            reveals: false,
            goal: None,
            focus_handle,
            selecting: None,
            caret_on: true,
            blink: None,
            _focus: [focused, blurred],
        }
    }

    /// The text as it is now, with its line ends.
    pub fn text(&self) -> &str {
        self.document.text()
    }

    /// Whether it is another text than the one it was made with.
    pub fn is_changed(&self) -> bool {
        self.document.is_changed()
    }

    /// Begins with this line at the top: a line, a byte of it, and how much of the row with that is above the edge. The caret
    /// is at its start. To be called before it is drawn.
    pub fn begin_at(&mut self, line: usize, byte: usize, above: f64) {
        let line = line.min(self.document.lines() - 1);
        let bytes = self.document.line(line);
        let at = (bytes.start + byte).min(bytes.end);
        self.document.move_to(at, false);
        self.begins = Some((line, byte, above));
    }

    /// What is at the top now, as [`TextArea::begin_at`] takes it.
    pub fn top(&mut self) -> (usize, usize, f64) {
        let top = self.rows.top();
        let row = (top.floor() as usize).min(self.document.row_count() - 1);
        let (bytes, _) = self.document.row(row);
        let line = self.document.line_of(bytes.start);
        let from = bytes.start - self.document.line(line).start;
        (line, from, top.fract())
    }

    /// Whether the last line is on the screen, and there are more than fit.
    pub fn is_at_end(&mut self) -> bool {
        self.rows.is_at_end()
    }

    /// The text with its lines.
    pub fn document(&self) -> &TextDocument {
        &self.document
    }

    /// Makes the letters larger or smaller.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if self.zoom != zoom {
            self.zoom = zoom;
            cx.notify();
        }
    }

    /// Lets the text be read and copied, but not changed.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            cx.notify();
        }
    }

    // --- Changes ---

    fn edit(&mut self, range: Range<usize>, new: &str, edit: Edit, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        match self.document.replace(range, new, edit, &mut self.breaks) {
            Some(true) => self.tell(cx),
            Some(false) => {}
            None => cx.emit(TextAreaEvent::TooLong),
        }
        self.moved(cx);
    }

    fn tell(&mut self, cx: &mut Context<Self>) {
        let changed = self.document.is_changed();
        if self.told != changed {
            self.told = changed;
            cx.emit(TextAreaEvent::Changed);
        }
    }

    /// The caret is somewhere else, and not by going up or down.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.goal = None;
        self.reveals = true;
        self.show_caret(cx);
    }

    fn target(&self, step: CaretStep) -> usize {
        let (document, caret) = (&self.document, self.document.caret());
        match step {
            CaretStep::Left => document.previous(caret),
            CaretStep::Right => document.next(caret),
            CaretStep::WordLeft => document.previous_word(caret),
            CaretStep::WordRight => document.next_word(caret),
            CaretStep::Start => 0,
            CaretStep::End => document.text().len(),
        }
    }

    fn on_edit(&mut self, action: &EditText, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.document.selection();
        match *action {
            EditText::Move(step) => {
                let target = match step {
                    CaretStep::Left if !selection.is_empty() => selection.start,
                    CaretStep::Right if !selection.is_empty() => selection.end,
                    step => self.target(step),
                };
                self.document.move_to(target, false);
                self.moved(cx);
            }
            EditText::Select(step) => {
                self.document.move_to(self.target(step), true);
                self.moved(cx);
            }
            EditText::Erase(step) => {
                let edit = match step {
                    _ if !selection.is_empty() => Edit::Whole,
                    CaretStep::Left => Edit::DeleteBack,
                    CaretStep::Right => Edit::DeleteForward,
                    _ => Edit::Whole,
                };
                let range = if selection.is_empty() {
                    let (caret, target) = (self.document.caret(), self.target(step));
                    caret.min(target)..caret.max(target)
                } else {
                    selection
                };
                self.edit(range, "", edit, cx);
            }
            EditText::SelectAll => {
                // What is on the screen stays there.
                self.document.select(0, self.text().len());
                self.goal = None;
                self.show_caret(cx);
            }
            EditText::Cut if self.read_only => {}
            EditText::Cut => {
                if self.copy(cx) {
                    self.edit(selection, "", Edit::Whole, cx);
                }
            }
            EditText::Copy => _ = self.copy(cx),
            EditText::Paste => self.paste(window, cx),
            EditText::Undo | EditText::Redo if self.read_only => {}
            EditText::Undo => {
                if self.document.undo(&mut self.breaks) {
                    self.tell(cx);
                    self.moved(cx);
                }
            }
            EditText::Redo => {
                if self.document.redo(&mut self.breaks) {
                    self.tell(cx);
                    self.moved(cx);
                }
            }
            EditText::Menu => {
                let position = self.caret_bounds().map_or_else(
                    || self.rows.handle.bounds().center(),
                    |bounds| bounds.bottom_left(),
                );
                let place = TextMenuPlace {
                    position,
                    by_keyboard: true,
                };
                self.open_menu(place, window, cx);
            }
        }
    }

    fn on_edit_lines(&mut self, action: &EditLines, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.document.selection();
        match *action {
            EditLines::Move(step) => self.step(step, false, window, cx),
            EditLines::Select(step) => self.step(step, true, window, cx),
            EditLines::NewLine => self.edit(selection, "\n", Edit::Whole, cx),
            EditLines::Tab => self.edit(selection, "\t", Edit::Type, cx),
        }
    }

    fn step(&mut self, step: LineStep, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let row = self.document.caret_row();
        let (bytes, _) = self.document.row(row);
        match step {
            LineStep::LineStart => {
                self.document.move_to(bytes.start, extend);
                self.moved(cx);
                return;
            }
            LineStep::LineEnd => {
                self.go_to(row, bytes.end, extend);
                self.moved(cx);
                return;
            }
            _ => {}
        }
        // A page leaves one row of what was there.
        let page = (self.fits().floor() as usize).saturating_sub(1).max(1);
        let last = self.document.row_count() - 1;
        let target = match step {
            LineStep::Up => row.checked_sub(1),
            LineStep::Down => Some(row + 1).filter(|row| *row <= last),
            LineStep::PageUp => (row > 0).then(|| row.saturating_sub(page)),
            _ => (row < last).then(|| (row + page).min(last)),
        };
        match step {
            LineStep::PageUp => self.rows.scroll_by(-(page as f64)),
            LineStep::PageDown => self.rows.scroll_by(page as f64),
            _ => {}
        }
        let goal = self.goal.unwrap_or_else(|| {
            let drawn = self.lay_out(row, window);
            drawn.left + drawn.caret(self.document.caret())
        });
        match target {
            Some(target) => {
                let drawn = self.lay_out(target, window);
                self.go_to(target, drawn.nearest(goal - drawn.left), extend);
            }
            // As in every editor of Windows: nothing above the first row but its start.
            None if matches!(step, LineStep::Up | LineStep::PageUp) => {
                self.document.move_to(0, extend);
            }
            None => self.document.move_to(self.text().len(), extend),
        }
        self.moved(cx);
        self.goal = Some(goal);
    }

    /// Puts the caret at a place in this row. The end of a row that goes on is also the start of the next one.
    fn go_to(&mut self, row: usize, offset: usize, extend: bool) {
        let (bytes, ends) = self.document.row(row);
        self.document.move_to(offset, extend);
        if offset == bytes.end && !ends {
            self.document.stay_at_row_end();
        }
    }

    fn copy(&self, cx: &mut Context<Self>) -> bool {
        let text = &self.text()[self.document.selection()];
        if text.is_empty() {
            return false;
        }
        cx.write_clipboard(
            ClipboardKind::Standard,
            ClipboardItem::new_string(for_clipboard(text).into_owned()),
        );
        true
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        // The program that owns the clipboard may take its time to hand the text over.
        let read = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| {
            let text = match read.await {
                Ok(item) => item.and_then(|item| item.text()),
                Err(error) => {
                    log::warn!("cannot read the clipboard: {error}");
                    None
                }
            };
            if let Some(text) = text {
                this.update(cx, |this, cx| {
                    let selection = this.document.selection();
                    this.edit(selection, &text, Edit::Whole, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Shows the caret now and lets it blink for a while.
    fn show_caret(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        cx.notify();
        let interval = cx.theme().system.caret_blink;
        let Some(interval) = interval.filter(|interval| !interval.is_zero()) else {
            self.blink = None;
            return;
        };
        // An even number of changes, so that the caret stays on in the end.
        let changes = (BLINK_FOR.as_millis() / interval.as_millis().max(1)).max(2) / 2 * 2;
        self.blink = Some(cx.spawn(async move |this, cx| {
            for _ in 0..changes {
                cx.background_executor().timer(interval).await;
                let shown = this.update(cx, |this, cx| {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }

    // --- The pointer ---

    /// The row under a place of the window and the byte nearest to it.
    fn hit(&mut self, position: Point<Pixels>, window: &Window) -> (usize, usize) {
        let bounds = self.rows.handle.bounds();
        let down = (position.y - bounds.top() - PADDING_Y) / self.rows.height.max(px(1.));
        let row = (self.rows.top() + f64::from(down)).max(0.).floor() as usize;
        let row = row.min(self.document.row_count() - 1);
        let x = position.x - bounds.left() - self.rows.handle.offset().x;
        let drawn = self.lay_out(row, window);
        (row, drawn.nearest(x - drawn.left))
    }

    fn on_press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        let (row, at) = self.hit(event.position, window);
        let start = match event.click_count {
            1 if event.modifiers.shift => {
                let anchor = self.document.anchor();
                self.go_to(row, at, true);
                anchor..anchor
            }
            1 => {
                self.go_to(row, at, false);
                at..at
            }
            2 => self.document.word_at(at),
            _ => self.document.whole_line(self.document.line_of(at)),
        };
        if event.click_count > 1 {
            self.document.select(start.start, start.end);
        }
        self.selecting = (event.click_count < 3).then_some(Selecting {
            start,
            by_words: event.click_count == 2,
            pointer: event.position,
            _goes_on: None,
        });
        self.goal = None;
        self.show_caret(cx);
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.rows.handle.bounds();
        let Some(selecting) = &mut self.selecting else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button came up outside the window.
            self.selecting = None;
            return;
        }
        selecting.pointer = event.position;
        let outside = event.position.y < bounds.top() || event.position.y > bounds.bottom();
        if !outside {
            selecting._goes_on = None;
        } else if selecting._goes_on.is_none() {
            selecting._goes_on = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(DRAG_STEP).await;
                    let went = this.update_in(cx, |this, window, cx| {
                        let bounds = this.rows.handle.bounds();
                        let Some(selecting) = &this.selecting else {
                            return false;
                        };
                        // Faster the farther away the pointer is.
                        let y = selecting.pointer.y;
                        let past =
                            (y - bounds.bottom()).max(px(0.)) + (y - bounds.top()).min(px(0.));
                        let rows = f64::from(past / this.rows.height.max(px(1.)));
                        this.rows
                            .scroll_by(rows.signum() * rows.abs().clamp(1., 20.));
                        this.reach(window, cx);
                        true
                    });
                    if !went.unwrap_or(false) {
                        return;
                    }
                }
            }));
        }
        self.reach(window, cx);
    }

    /// Selects from where the button went down to the pointer.
    fn reach(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(selecting) = &self.selecting else {
            return;
        };
        let (start, by_words) = (selecting.start.clone(), selecting.by_words);
        let (row, at) = self.hit(selecting.pointer, window);
        if by_words {
            let word = self.document.word_at(at);
            if at < start.start {
                self.document.select(start.end, word.start);
            } else {
                self.document.select(start.start, word.end.max(start.end));
            }
        } else {
            self.document.select(start.start, at);
            self.go_to(row, at, true);
        }
        self.goal = None;
        self.show_caret(cx);
    }

    fn on_right_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        let (row, at) = self.hit(event.position, window);
        let selection = self.document.selection();
        if selection.is_empty() || !(selection.start..=selection.end).contains(&at) {
            self.go_to(row, at, false);
        }
        self.goal = None;
        self.show_caret(cx);
        let place = TextMenuPlace {
            position: event.position,
            by_keyboard: false,
        };
        self.open_menu(place, window, cx);
    }

    fn open_menu(&self, place: TextMenuPlace, window: &mut Window, cx: &mut Context<Self>) {
        let menu = TextMenu {
            place,
            focus: self.focus_handle.clone(),
            can_undo: self.document.can_undo() && !self.read_only,
            can_change: !self.read_only,
            is_empty: self.text().is_empty(),
            has_selection: !self.document.selection().is_empty(),
            may_leave: true,
        };
        open_text_menu(menu, window, cx);
    }

    /// The space for the scroll bar is lower than a very long text. Then the wheel would run through a thousand rows.
    fn on_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_squeezed() && !event.modifiers.modified() {
            let view = self.rows.handle.bounds().size;
            let distance = event.delta.pixel_delta(window.line_height(), view).y;
            let distance = distance / self.rows.height.max(px(1.));
            self.rows.scroll_by(f64::from(-distance));
            cx.stop_propagation();
            cx.notify();
        }
    }

    // --- Drawing ---

    /// How many rows fit between the spaces above and below.
    fn fits(&self) -> f64 {
        let room = f64::from((self.rows.view - PADDING_Y * 2.).as_f32());
        (room / f64::from(self.rows.height.as_f32().max(1.))).max(1.)
    }

    fn lay_out(&self, row: usize, window: &Window) -> Row {
        let mut row = Row::new(&self.document, row, &self.look, window);
        self.align(&mut row);
        row
    }

    /// Hebrew and Arabic start at the right.
    fn align(&self, row: &mut Row) {
        row.left = PADDING_X;
        if row.shown.rtl {
            let edge = self.across.max(self.widest);
            row.left += edge - row.shape.width();
        }
    }

    /// How wide the text is with the space beside it. Broken rows need no more than there is.
    fn wide(&self) -> Pixels {
        match self.wraps {
            true => px(0.),
            false => self.widest + CARET_WIDTH + PADDING_X * 2.,
        }
    }

    /// Breaks the lines if the room or the letters are others. What is at the top stays there.
    fn break_lines(&mut self, window: &Window) {
        let made_for = (self.across, self.look.size);
        if self.broken_for == Some(made_for) {
            return;
        }
        let first = self.broken_for.is_none();
        if self
            .broken_for
            .is_none_or(|(_, size)| size != self.look.size)
        {
            let text_system = window.text_system().clone();
            let (font, size) = (text_system.resolve_font(&self.look.font), self.look.size);
            let measure = move |letter| text_system.layout_width(font, size, letter).as_f32();
            self.breaks = Breaks::new(0., self.wraps, measure);
            self.widest = px(0.);
        }
        let top = match self.begins.take() {
            Some(top) => top,
            None if first => (0, 0, 0.),
            None => self.top(),
        };
        if self.document.row_count() > self.document.lines() {
            // A broken row was as wide as the room before.
            self.widest = px(0.);
        }
        self.breaks.resize(self.across.as_f32(), self.wraps);
        self.document.break_all(&mut self.breaks);
        self.broken_for = Some(made_for);
        self.rows.count = self.document.row_count() as u64;
        let (line, byte, above) = top;
        let bytes = self.document.line(line);
        let row = self.document.row_of((bytes.start + byte).min(bytes.end));
        self.rows.scroll_to(row as f64 + above);
    }

    fn draw(
        &mut self,
        room: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let style = TERMINAL.scaled(theme.fonts.scale * self.zoom);
        self.look = Look {
            font: theme.fonts.mono.clone(),
            size: style.size,
            color: theme.colors.text_fill_color_primary,
        };
        self.across = (room.width - PADDING_X * 2.).max(NARROWEST);
        self.rows.height = style.line_height;
        self.rows.around = PADDING_Y * 2.;
        self.rows.view = ScrollPane::view(room, self.wide()).height;
        self.break_lines(window);
        self.rows.count = self.document.row_count() as u64;
        if self.reveals {
            let (top, caret) = (self.rows.top(), self.document.caret_row() as f64);
            if caret < top {
                self.rows.scroll_to(caret);
            } else if caret + 1. > top + self.fits() {
                self.rows.scroll_to(caret + 1. - self.fits());
            }
        }
        let top = self.rows.top();
        let first = top.floor() as usize;
        let last = first + self.rows.rows_visible().ceil() as usize + 1;
        let mut drawn = std::mem::take(&mut self.drawn);
        drawn.clear();
        for row in first..last.min(self.document.row_count()) {
            drawn.push(Row::new(&self.document, row, &self.look, window));
        }
        let widest = drawn.iter().map(|row| row.shape.width());
        self.widest = widest.fold(self.widest, Pixels::max);
        drawn.iter_mut().for_each(|row| self.align(row));
        self.drawn = drawn;
        if self.rows.view != ScrollPane::view(room, self.wide()).height {
            // One of these is the first that needs the bar at the bottom, which takes the place of the last one.
            return self.draw(room, window, cx);
        }
        if std::mem::take(&mut self.reveals)
            && let Some(caret) = self.caret_in_text()
        {
            let hidden = (self.wide() - room.width).max(px(0.));
            let now = -self.rows.handle.offset().x;
            let x = now
                .min(caret - PADDING_X)
                .max(caret + CARET_WIDTH + PADDING_X - room.width)
                .clamp(px(0.), hidden);
            let y = self.rows.handle.offset().y;
            self.rows.handle.set_offset(point(-x, y));
        }

        let this = cx.entity();
        let painted = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| Self::paint(&this, bounds, top, window, cx),
        )
        .absolute()
        .inset_0();
        let (wide, space) = (self.wide(), self.rows.space() + PADDING_Y * 2.);
        let handle = self.rows.handle.clone();
        let content = div()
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
                    .on_scroll(cx.listener(Self::on_wheel))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_press))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_press)),
            );
        let id = |part: &str| format!("{}.{part}", self.id);
        ScrollPane::new(content, Scrollbar::vertical(id("scroll"), &handle))
            .across(Scrollbar::horizontal(id("scroll_across"), &handle), wide)
            .into_any_element()
    }

    /// Where the caret is, from the left end of the text, if its row is on the screen.
    fn caret_in_text(&self) -> Option<Pixels> {
        let row = self.document.caret_row();
        let row = self.drawn.iter().find(|drawn| drawn.row == row)?;
        Some(row.left + row.caret(self.document.caret()))
    }

    /// The caret in the window.
    fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let origin = self.origin(self.document.caret_row())?;
        let caret = origin + point(self.caret_in_text()?, px(0.));
        Some(Bounds::new(caret, size(CARET_WIDTH, self.rows.height)))
    }

    /// Where a row that is on the screen begins in the window, before the space at its side.
    fn origin(&self, row: usize) -> Option<Point<Pixels>> {
        let first = self.drawn.first()?.row;
        let bounds = self.rows.handle.bounds();
        // As in `top`, but that may move what it is asked about.
        let top = self.rows.last_top();
        let down = (row as f64 - top) * f64::from(self.rows.height.as_f32());
        (row >= first && row < first + self.drawn.len()).then(|| {
            point(
                bounds.left() + self.rows.handle.offset().x,
                bounds.top() + PADDING_Y + px(down as f32),
            )
        })
    }

    fn paint(
        this: &gpui::Entity<Self>,
        bounds: Bounds<Pixels>,
        top: f64,
        window: &mut Window,
        cx: &mut App,
    ) {
        let area = this.read(cx);
        let colors = cx.theme().colors;
        let highlight = colors.system_accent_color.opacity(0.35);
        let height = area.rows.height;
        let offset = area.rows.handle.offset().x;
        let selection = area.document.selection();
        let focus_handle = area.focus_handle.clone();
        let shows_caret = selection.is_empty()
            && area.caret_on
            && !area.read_only
            && focus_handle.is_focused(window)
            && window.is_window_active();
        let caret = shows_caret.then(|| area.document.caret_row());
        let is_selecting = area.selecting.is_some();
        let mut quads = Vec::new();
        let mut lines = Vec::new();
        for row in &area.drawn {
            let down = (row.row as f64 - top) * f64::from(height.as_f32());
            let origin = window.pixel_snap_point(point(
                bounds.left() + offset + row.left,
                bounds.top() + PADDING_Y + px(down as f32),
            ));
            let mut quad = |from: Pixels, to: Pixels, color| {
                let corners = (point(from, px(0.)), point(to, height));
                quads.push(fill(
                    Bounds::from_corners(origin + corners.0, origin + corners.1),
                    color,
                ));
            };
            if !selection.is_empty() {
                for part in row.cover(&selection) {
                    quad(part.start, part.end, highlight);
                }
                let end = row.bytes.end;
                if row.ends && selection.start <= end && selection.end > end {
                    let width = row.shape.width();
                    match row.shown.rtl {
                        true => quad(-LINE_END, px(0.), highlight),
                        false => quad(width, width + LINE_END, highlight),
                    }
                }
            }
            if caret == Some(row.row) {
                // On a whole device pixel, or the line is blurred over two.
                let scale = window.scale_factor();
                let x = row.caret(area.document.caret());
                let x = px((f32::from(x) * scale).round() / scale);
                quad(x, x + CARET_WIDTH, colors.text_fill_color_primary);
            }
            lines.push((row.shape.clone(), origin));
        }

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, this.clone()),
            cx,
        );
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in quads {
                window.paint_quad(quad);
            }
            for (line, origin) in lines {
                line.paint(origin, height, TextAlign::Left, None, window, cx)
                    .unwrap_or_else(|error| log::warn!("cannot draw a line: {error:#}"));
            }
        });

        if is_selecting {
            // Listeners of the window and not of the element: a selection goes on when the pointer leaves the text.
            window.on_mouse_event({
                let this = this.clone();
                move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        this.update(cx, |this, cx| this.on_drag(event, window, cx));
                        cx.stop_propagation();
                    }
                }
            });
            window.on_mouse_event({
                let this = this.clone();
                move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        this.update(cx, |this, cx| {
                            this.selecting = None;
                            cx.notify();
                        });
                    }
                }
            });
        }
    }

    /// What an accessibility tool is told.
    fn value(&self) -> String {
        if self.text().len() <= MOST_TOLD {
            return self.text().to_owned();
        }
        let rows = self.drawn.first().zip(self.drawn.last());
        let bytes = rows.map_or(0..0, |(first, last)| first.bytes.start..last.bytes.end);
        self.text().get(bytes).unwrap_or_default().to_owned()
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        div()
            .control(self.id.clone(), Role::MultilineTextInput, self.name.clone())
            .aria_value(self.value())
            .when(self.read_only, |area| area.aria_disabled(true))
            .key_context(KEY_CONTEXT)
            .size_full()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_edit))
            .on_action(cx.listener(Self::on_edit_lines))
            .on_a11y_action(AccessibleAction::SetValue, {
                let this = cx.weak_entity();
                move |data, _, cx| {
                    let Some(ActionData::Value(value)) = data else {
                        return;
                    };
                    this.update(cx, |this, cx| {
                        let all = 0..this.text().len();
                        this.edit(all, value, Edit::Whole, cx);
                    })
                    .ok();
                }
            })
            .child(container_query(move |room, window, cx| {
                this.update(cx, |this, cx| this.draw(room, window, cx))
            }))
    }
}

impl TextArea {
    /// The part of the text new input replaces.
    fn input_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| self.bytes(&range))
            .or_else(|| self.document.marked())
            .unwrap_or_else(|| self.document.selection())
    }

    fn bytes(&self, units: &Range<usize>) -> Range<usize> {
        let start = self.document.of_utf16(units.start);
        match units.is_empty() {
            true => start..start,
            false => start..self.document.of_utf16(units.end).max(start),
        }
    }

    fn units(&self, bytes: &Range<usize>) -> Range<usize> {
        let start = self.document.to_utf16(bytes.start);
        let long = self
            .text()
            .get(bytes.clone())
            .map_or(0, |text| text.chars().map(char::len_utf16).sum());
        start..start + long
    }
}

/// What a key or an input method gives, without what no key should write into a file.
fn typed(text: &str) -> String {
    let writes = |letter: &char| !letter.is_control() || matches!(letter, '\t' | '\r' | '\n');
    text.chars().filter(writes).collect()
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.bytes(&range);
        *adjusted = Some(self.units(&range));
        Some(self.text().get(range)?.to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.units(&self.document.selection()),
            reversed: self.document.reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        Some(self.units(&self.document.marked()?))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.document.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.input_range(range);
        self.edit(range, &typed(text), Edit::Type, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = self.input_range(range);
        let text = typed(text);
        // The selection is relative to the new text and counts UTF-16 units, as everything from an input method.
        let bytes = |units: usize| {
            let mut left = units;
            text.char_indices()
                .find(|(_, c)| {
                    let here = left == 0;
                    left = left.saturating_sub(c.len_utf16());
                    here
                })
                .map_or(text.len(), |(index, _)| index)
        };
        let selected = selected.map_or(text.len()..text.len(), |selected| {
            bytes(selected.start)..bytes(selected.end)
        });
        self.document
            .compose(range, &text, selected, &mut self.breaks);
        self.tell(cx);
        self.moved(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.bytes(&range);
        let row = self.document.row_of(range.start);
        let origin = self.origin(row)?;
        let row = self.drawn.iter().find(|drawn| drawn.row == row)?;
        let x = |offset| origin.x + row.left + row.caret(offset);
        let (start, end) = (x(range.start), x(range.end));
        Some(Bounds::from_corners(
            point(start.min(end), origin.y),
            point(start.max(end), origin.y + self.rows.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (_, at) = self.hit(position, window);
        Some(self.document.to_utf16(at))
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.bytes(&range);
        self.document.select(range.start, range.end);
        self.moved(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.document.to_utf16(self.text().len()))
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.read_only
    }
}

#[cfg(test)]
mod tests;
