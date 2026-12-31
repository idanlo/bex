//! The pointer in the list: pressing rows, and the selection rectangle.

use std::{ops::Range, rc::Rc};

use bex_core::dir::{Selection, Slot};
use bex_ui::{ActiveTheme as _, list_text_width, metrics};
use bex_workbench::OpenIn;
use gpui::{
    Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Styled as _, Window, canvas, div, point,
    prelude::FluentBuilder as _, px, size,
};

use crate::{
    groups::{Plan, Stop},
    header::ROW_MARGIN,
    tab::FilesTab,
    tips::Part,
};

/// How far the pointer moves before a press becomes a drag: Windows' own distance.
const DRAG_DISTANCE: Pixels = px(4.);
/// This close to the edge the list scrolls by itself while a rectangle is drawn.
const SCROLL_EDGE: Pixels = px(24.);
/// The space above the first row.
pub(crate) const LIST_TOP: Pixels = px(2.);

/// What the button that is down has done so far.
#[derive(Default)]
pub(crate) struct Pointer {
    pub press: Option<Press>,
    pub marquee: Option<Marquee>,
}

/// The left button went down in the list.
pub(crate) struct Press {
    at: Point<Pixels>,
    modifiers: Modifiers,
    /// The item it went down on.
    pub slot: Option<Slot>,
    /// On the icon, the name, or an item that was selected already: moving drags files.
    pub on_item: bool,
    /// On the name of the only selected item, while the list had the keyboard: the second click of a rename.
    again: bool,
    /// What it does to the selection once the button comes up.
    waits: Option<Waits>,
    /// What was selected before it.
    before: Rc<Selection>,
}

impl Press {
    /// The window came to the front with it. That is all this click was for.
    pub fn only_activates(&mut self) {
        self.again = false;
    }
}

/// What a press on a selected item does when no drag starts from it. Done at once, it would change what is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waits {
    /// Selects only this one of several.
    Select,
    /// Ctrl: takes it out of the selection.
    Toggle,
}

/// The selection rectangle.
pub(crate) struct Marquee {
    /// Where it started, from the top of the first row.
    start: Point<Pixels>,
    /// Where the pointer is, in the window.
    pointer: Point<Pixels>,
    before: Rc<Selection>,
    modifiers: Modifiers,
    /// The list is scrolling by itself.
    scrolling: bool,
}

/// Where things are in the list on the screen.
#[derive(Clone)]
pub(crate) struct Geometry {
    bounds: Bounds<Pixels>,
    offset: Pixels,
    /// How far the list is scrolled sideways: zero or less.
    across: Pixels,
    /// Where the last column ends. What is right of it belongs to the folder.
    end: Pixels,
    plan: Plan,
}

impl Geometry {
    /// The left edge of the list, in the window.
    pub fn left(&self) -> Pixels {
        self.bounds.left()
    }

    /// The header at a point of the window. It is as wide as the list, however far that is scrolled sideways.
    pub fn header_at(&self, at: Point<Pixels>) -> Option<usize> {
        let beside = at.x - self.bounds.left();
        let on = beside >= ROW_MARGIN && at.x < self.bounds.right() - metrics::LIST_MARGIN_END;
        match self.plan.at(self.inside(at).y)? {
            (section, None) if on => Some(section),
            _ => None,
        }
    }

    /// Where a header is in the window.
    pub fn header_bounds(&self, section: usize) -> Bounds<Pixels> {
        let at = self.plan.extent(Stop::Header(section));
        let origin = self.bounds.origin + point(ROW_MARGIN, LIST_TOP + self.offset + at.start);
        Bounds::new(origin, size(px(200.), at.end - at.start))
    }

    /// A point of the window, from the top left of the first row.
    fn inside(&self, at: Point<Pixels>) -> Point<Pixels> {
        point(
            at.x - self.bounds.left() - self.across,
            at.y - self.bounds.top() - LIST_TOP - self.offset,
        )
    }

    /// The row at a point of the window.
    fn row_at(&self, at: Point<Pixels>) -> Option<usize> {
        let inside = self.inside(at);
        if inside.y < px(0.) || inside.x < ROW_MARGIN || inside.x >= self.end {
            return None;
        }
        let lines = &self.plan.lines;
        let (section, line) = self.plan.at(inside.y)?;
        let line = line?;
        let rows = &self.plan.sections()[section].rows;
        let mut row = rows.start + line * lines.per_line;
        if let Some(cells) = &lines.cells {
            // What is between the cells belongs to the folder.
            row += ((inside.x - ROW_MARGIN) / cells.pitch()).floor() as usize;
            if row >= rows.end {
                return None;
            }
            let in_cell = inside - point(self.plan.left_of(row), self.plan.top_of(row));
            if in_cell.x >= cells.size.width || in_cell.y >= cells.size.height {
                return None;
            }
        }
        (row < rows.end).then_some(row)
    }

    /// Where a row is in the window. In Details it is as wide as a menu that opens at it needs.
    fn bounds_of(&self, row: usize) -> Bounds<Pixels> {
        let origin = self.bounds.origin + point(self.across, LIST_TOP + self.offset);
        Bounds::new(
            origin + point(self.plan.left_of(row), self.plan.top_of(row)),
            match &self.plan.lines.cells {
                Some(cells) => cells.size,
                None => size(px(200.), self.plan.lines.height),
            },
        )
    }

    /// The rows that a rectangle between two points touches. Headers and what is behind them don't count.
    fn touched(&self, a: Point<Pixels>, b: Point<Pixels>) -> Touched {
        let sections = self.plan.sections().iter().enumerate();
        let open = sections.filter(|(_, section)| !section.closed);
        let blocks = open.filter_map(|(at, section)| {
            let body = point(px(0.), self.plan.body(at));
            let block = self.touched_in(section.rows.len(), a - body, b - body);
            (!block.is_empty()).then_some((section.rows.start, block))
        });
        Touched(blocks.collect())
    }

    /// The same in a section of so many rows, from its first line.
    fn touched_in(&self, rows: usize, a: Point<Pixels>, b: Point<Pixels>) -> Block {
        let height = self.plan.lines.height;
        let (top, bottom) = (a.y.min(b.y), a.y.max(b.y));
        let first = (top / height).floor().max(0.) as usize;
        let end = (bottom / height).ceil().max(0.) as usize;
        let per_line = self.plan.lines.per_line;
        let Some(cells) = &self.plan.lines.cells else {
            return Block::new(first..end, 0..1, 1, rows);
        };
        // The space between cells is at the bottom and at the right of each.
        let below = top - height * first as f32 >= cells.size.height;
        let (left, right) = (a.x.min(b.x) - ROW_MARGIN, a.x.max(b.x) - ROW_MARGIN);
        let first_beside = (left / cells.pitch()).floor().max(0.) as usize;
        let beyond = left - cells.pitch() * first_beside as f32 >= cells.size.width;
        let end_beside = (right / cells.pitch()).ceil().max(0.) as usize;
        Block::new(
            first + usize::from(below)..end,
            first_beside + usize::from(beyond)..end_beside.min(per_line),
            per_line,
            rows,
        )
    }
}

/// What the selection rectangle touches: in each group it reaches, by the first row of the group.
#[derive(Debug)]
struct Touched(Vec<(usize, Block)>);

impl Touched {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The rows, in as few pieces as possible.
    fn ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.0.iter().flat_map(|(from, block)| {
            let ranges = block.ranges();
            ranges.map(move |rows| from + rows.start..from + rows.end)
        })
    }

    /// The one in a corner: where the pointer is.
    fn corner(&self, at_end: bool, at_right: bool) -> Option<usize> {
        let (from, block) = match at_end {
            true => self.0.last()?,
            false => self.0.first()?,
        };
        Some(from + block.corner(at_end, at_right)?)
    }
}

/// Cells of one group: so many lines, and in each the same ones beside each other.
#[derive(Debug, PartialEq, Eq)]
struct Block {
    lines: Range<usize>,
    beside: Range<usize>,
    per_line: usize,
    rows: usize,
}

impl Block {
    fn new(lines: Range<usize>, beside: Range<usize>, per_line: usize, rows: usize) -> Self {
        let first = beside.start.min(per_line);
        let beside = first..beside.end.max(first);
        // Lines that end before the rectangle begins have nothing in it.
        let end = lines.end.min(rows.saturating_sub(first).div_ceil(per_line));
        Self {
            lines: match beside.is_empty() {
                true => 0..0,
                false => lines.start.min(end)..end,
            },
            beside,
            per_line,
            rows,
        }
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The rows, in as few pieces as possible: half a million files are one if whole lines are touched.
    fn ranges(&self) -> impl Iterator<Item = Range<usize>> + use<> {
        let (per_line, rows) = (self.per_line, self.rows);
        let whole = self.beside.len() == per_line;
        let (lines, beside) = match whole {
            true => (
                0..usize::from(!self.lines.is_empty()),
                self.lines.start * per_line..self.lines.end * per_line,
            ),
            false => (self.lines.clone(), self.beside.clone()),
        };
        lines.map(move |line| {
            let start = line * per_line;
            start + beside.start..(start + beside.end).min(rows)
        })
    }

    /// The one in a corner: where the pointer is.
    fn corner(&self, at_end: bool, at_right: bool) -> Option<usize> {
        let line = match at_end {
            true => self.lines.end.checked_sub(1)?,
            false => self.lines.start,
        };
        let beside = match at_right {
            true => self.beside.end.checked_sub(1)?,
            false => self.beside.start,
        };
        Some((line * self.per_line + beside).min(self.rows.checked_sub(1)?))
    }
}

impl FilesTab {
    pub(crate) fn geometry(&self) -> Option<Geometry> {
        let listing = self.ready()?;
        let handle = listing.scroll.0.borrow().base_handle.clone();
        let lines = listing.lines;
        Some(Geometry {
            bounds: handle.bounds(),
            offset: handle.offset().y,
            across: handle.offset().x,
            end: match lines.cells {
                Some(_) => lines.left_of(lines.per_line - 1) + lines.width(),
                None => ROW_MARGIN + self.columns.width(),
            },
            plan: listing.plan.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn row_of_slot(&self, slot: Slot) -> Option<usize> {
        self.ready()?.snapshot.row_of(slot)
    }

    /// The row at a point of the window.
    pub(crate) fn row_at(&self, at: Point<Pixels>) -> Option<usize> {
        self.geometry()?.row_at(at)
    }

    /// Where a row is in the window, for a menu that opens at it.
    pub(crate) fn row_bounds(&self, row: usize) -> Option<Bounds<Pixels>> {
        let mut geometry = self.geometry()?;
        geometry.across = px(0.); // also of a list that is scrolled sideways
        Some(geometry.bounds_of(row))
    }

    /// Whether the name of an item is shortened in the room it has: all of `bounds` in Details.
    pub(crate) fn is_name_cut(
        &self,
        row: usize,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<bool> {
        let listing = self.ready()?;
        if let Some(cells) = &listing.lines.cells {
            let name = listing.snapshot.row(row)?.name.display().into_owned();
            return Some(Self::is_cut_in_cell(&name, cells, window, cx));
        }
        Some(self.name_width(row, window, cx)? > bounds.size.width)
    }

    /// How wide the icon and the whole name of a row are.
    fn name_width(&self, row: usize, window: &Window, cx: &Context<Self>) -> Option<Pixels> {
        let item = self.ready()?.snapshot.row(row)?;
        let text = item.name.display().into_owned().into();
        let text = list_text_width(&text, &cx.theme().fonts, window);
        Some(metrics::ICON_SIZE + metrics::SPACE_S + text)
    }

    /// The part of a row at a point of the window, and where it is: the icon and the text of the name without the empty
    /// part of the column, or the size. In a grid the whole cell is the name.
    pub(crate) fn part_at(
        &self,
        at: Point<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(usize, Part, Bounds<Pixels>)> {
        let geometry = self.geometry()?;
        let row = geometry.row_at(at)?;
        if geometry.plan.lines.cells.is_some() {
            return Some((row, Part::Name, geometry.bounds_of(row)));
        }
        let x = geometry.inside(at).x;
        let top = geometry.bounds_of(row).top();
        let part = |part, from: Pixels, to: Pixels| {
            let origin = point(geometry.bounds.left() + geometry.across + from, top);
            let bounds = Bounds::new(origin, size(to - from, geometry.plan.lines.height));
            (x >= from && x < to).then_some((row, part, bounds))
        };
        // The name is the first column, and a long one is cut at its end.
        let mut from = ROW_MARGIN;
        for column in self.columns.shown().iter() {
            let to = from + column.width;
            if x >= to {
                from = to;
                continue;
            }
            return match column.id {
                "name" => {
                    let start = from + metrics::SPACE_S;
                    let width = self.name_width(row, window, cx)?;
                    part(
                        Part::Name,
                        start,
                        (start + width).min(to - metrics::SPACE_S),
                    )
                }
                "size" => part(Part::Size, from, to),
                _ => None,
            };
        }
        None
    }

    /// Whether a point is on the icon or the text of the name, and not in the empty part of the column.
    fn on_name(&self, at: Point<Pixels>, window: &Window, cx: &Context<Self>) -> bool {
        matches!(self.part_at(at, window, cx), Some((_, Part::Name, _)))
    }

    /// Whether a second click there is about the name. In a grid that is the text, and not the picture above it.
    fn on_text(&self, at: Point<Pixels>, window: &Window, cx: &Context<Self>) -> bool {
        let Some((_, Part::Name, bounds)) = self.part_at(at, window, cx) else {
            return false;
        };
        let cells = self.ready().and_then(|listing| listing.lines.cells);
        cells.is_none_or(|cells| at.y >= bounds.top() + cells.name_top())
    }

    pub(crate) fn left_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.typed.forget();
        self.hide_tip(cx);
        let Some(listing) = self.ready() else {
            return;
        };
        if let Some(section) = self.header_at(event.position) {
            return self.header_down(section, event, cx);
        }
        let row = self.row_at(event.position);
        let slot = row.and_then(|row| listing.snapshot.slot(row));
        let was_selected = slot.is_some_and(|slot| listing.selection.contains(slot));
        let several = listing.selection.len() > 1;
        let before = listing.selection.clone();
        let modifiers = event.modifiers;
        let plain = !modifiers.control && !modifiers.shift;
        if let Some(row) = row
            && event.click_count == 2
            && plain
        {
            self.pointer.press = None;
            self.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
            return self.open_selected(OpenIn::Here, window, cx);
        }
        let waits = match (modifiers.control, modifiers.shift) {
            (false, false) if was_selected && several => Some(Waits::Select),
            (true, false) if was_selected => Some(Waits::Toggle),
            _ => None,
        };
        let now = cx.background_executor().now();
        let settled = window.is_window_active()
            && self
                .activated
                .is_none_or(|since| now - since >= self.double_click);
        let again = plain
            && settled
            && was_selected
            && !several
            && event.click_count == 1
            && self.focus_handle.is_focused(window)
            && self.on_text(event.position, window, cx);
        self.second_click = None;
        self.pointer.press = Some(Press {
            at: event.position,
            modifiers,
            slot,
            on_item: was_selected || self.on_name(event.position, window, cx),
            again,
            waits,
            before,
        });
        match row {
            Some(row) if waits.is_none() => {
                self.change_selection(cx, |selection, snapshot| {
                    match (modifiers.control, modifiers.shift) {
                        (false, false) => selection.select(snapshot, row),
                        (true, false) => selection.toggle(snapshot, row),
                        (false, true) => selection.extend_to(snapshot, row),
                        (true, true) => selection.add_range_to(snapshot, row),
                    }
                })
            }
            // The focus stays, also when it was on an item that is not selected any more.
            None if plain => self.change_selection(cx, |selection, _| selection.clear()),
            _ => {}
        }
        cx.notify(); // the button is followed outside of the list too
    }

    /// The pointer moved over the list with a button down. [`follow`] does this too, also outside of the list, but only
    /// from the next frame on, and the start of a quick drag comes before that.
    pub(crate) fn pressed_over(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pointer.press.is_some() && self.pointer.marquee.is_none() {
            self.pointer_moved(event, window, cx);
        }
    }

    fn pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            // It came up where nobody told us.
            self.pointer = Pointer::default();
            return cx.notify();
        }
        if let Some(marquee) = &mut self.pointer.marquee {
            marquee.pointer = event.position;
            return self.marquee_moved(window, cx);
        }
        let Some(press) = &mut self.pointer.press else {
            return;
        };
        let moved = event.position - press.at;
        if moved.x.abs().max(moved.y.abs()) < DRAG_DISTANCE {
            return;
        }
        if press.on_item {
            // From here on it is a drag, also while it has to wait: the button that comes up is no click on the item.
            press.again = false;
            press.waits = None;
            // A list from memory. The drag starts with the next move after the list is right: what is dropped on the
            // Recycle Bin must be what the person sees.
            if !self.is_compared(cx) {
                return;
            }
            return self.drag_files(window, cx);
        }
        let (start, modifiers) = (press.at, press.modifiers);
        // Without what the press itself has done to the row it was on.
        let mut before = press.before.clone();
        let Some(geometry) = self.geometry() else {
            return;
        };
        if !modifiers.control && !modifiers.shift {
            Rc::make_mut(&mut before).clear();
        }
        self.pointer.marquee = Some(Marquee {
            start: geometry.inside(start),
            pointer: event.position,
            before,
            modifiers,
            scrolling: false,
        });
        self.marquee_moved(window, cx);
    }

    /// Selects what the rectangle touches now.
    fn marquee_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(geometry) = self.geometry() else {
            return;
        };
        let Some(marquee) = &mut self.pointer.marquee else {
            return;
        };
        let end = geometry.inside(marquee.pointer);
        let touched = geometry.touched(marquee.start, end);
        let toggles = marquee.modifiers.control;
        let before = marquee.before.clone();
        let near = scroll_speed(marquee.pointer.y, geometry.bounds) != px(0.);
        if near && !marquee.scrolling {
            marquee.scrolling = true;
            Self::scroll_with_marquee(window, cx);
        }
        let Some(listing) = self.ready_mut() else {
            return;
        };
        let mut selection = Selection::clone(&before);
        if toggles {
            for row in touched.ranges().flatten() {
                let slot = listing.snapshot.slot(row);
                let was = slot.is_some_and(|slot| before.contains(slot));
                selection.set_rows(&listing.snapshot, row..row + 1, !was);
            }
        } else {
            for rows in touched.ranges() {
                selection.set_rows(&listing.snapshot, rows, true);
            }
        }
        let start = marquee_start(&self.pointer);
        let to_row = touched.corner(end.y >= start.y, end.x >= start.x);
        let Some(listing) = self.ready_mut() else {
            return;
        };
        if let Some(row) = to_row.filter(|_| !touched.is_empty()) {
            selection.focus_row(&listing.snapshot, row);
        }
        listing.selection = Rc::new(selection);
        self.selection_changed(cx);
    }

    /// Goes on for as long as the pointer is near the edge, once per frame.
    fn scroll_with_marquee(window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |tab, window, cx| {
            let Some(geometry) = tab.geometry() else {
                return;
            };
            let Some(marquee) = &mut tab.pointer.marquee else {
                return;
            };
            let speed = scroll_speed(marquee.pointer.y, geometry.bounds);
            if speed == px(0.) {
                marquee.scrolling = false;
                return;
            }
            if let Some(listing) = &tab.listing {
                let handle = listing.scroll.0.borrow().base_handle.clone();
                let hidden = handle.max_offset().y;
                let offset = (handle.offset().y - speed).clamp(-hidden.abs(), px(0.));
                handle.set_offset(point(handle.offset().x, offset));
            }
            Self::scroll_with_marquee(window, cx);
            tab.marquee_moved(window, cx);
        });
    }

    /// The list hears it as well as [`follow`]: a tap on a touchpad is over before there is another frame.
    pub(crate) fn left_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.stop_fetching(cx);
        if self.pointer.press.is_none() {
            return;
        }
        let pointer = std::mem::take(&mut self.pointer);
        if let (None, Some(press)) = (&pointer.marquee, &pointer.press)
            && press.again
            && let Some(slot) = press.slot
        {
            self.clicked_again(slot, cx);
        }
        if pointer.marquee.is_none()
            && let Some(press) = pointer.press
            && let Some(waits) = press.waits
            && let Some(slot) = press.slot
        {
            self.change_selection(cx, |selection, snapshot| {
                match (snapshot.row_of(slot), waits) {
                    (Some(row), Waits::Select) => selection.select(snapshot, row),
                    (Some(row), Waits::Toggle) => selection.toggle(snapshot, row),
                    (None, _) => {}
                }
            });
        }
        cx.notify();
    }

    /// Esc while a rectangle is drawn: the selection is what it was. Returns whether there was one.
    pub(crate) fn cancel_marquee(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(marquee) = std::mem::take(&mut self.pointer).marquee else {
            return false;
        };
        if let Some(listing) = self.ready_mut() {
            listing.selection = marquee.before;
        }
        self.selection_changed(cx);
        true
    }

    /// Scrolls when files are dragged close to the top or the bottom. Windows reports a drag that rests, too.
    pub(crate) fn scroll_at_edge(&self, at: Point<Pixels>) {
        let Some((listing, geometry)) = self.ready().zip(self.geometry()) else {
            return;
        };
        let speed = scroll_speed(at.y, geometry.bounds);
        if speed != px(0.) {
            let handle = listing.scroll.0.borrow().base_handle.clone();
            let hidden = handle.max_offset().y;
            let offset = (handle.offset().y - speed).clamp(-hidden.abs(), px(0.));
            handle.set_offset(point(handle.offset().x, offset));
        }
    }

    pub(crate) fn middle_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_tip(cx);
        let folder = self.row_at(event.position).and_then(|row| {
            let listing = self.ready()?;
            let item = listing.snapshot.row(row)?;
            item.kind.is_container().then_some(item.slot)
        });
        let location = folder.and_then(|slot| self.ready()?.snapshot.location_of(slot));
        if let Some(location) = location {
            self.open_place(location, OpenIn::Background, window, cx);
        }
    }

    /// Follows the button that is down, wherever the pointer goes, and draws the rectangle.
    pub(crate) fn render_pointer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.pointer.press.as_ref()?;
        let tab = cx.entity();
        let follow = canvas(|_, _, _| {}, move |_, (), window, _| follow(&tab, window))
            .absolute()
            .size_0();
        let rectangle =
            self.pointer
                .marquee
                .as_ref()
                .zip(self.geometry())
                .map(|(marquee, geometry)| {
                    let to = geometry.inside(marquee.pointer);
                    let shown = Bounds::from_corners(
                        point(marquee.start.x.min(to.x), marquee.start.y.min(to.y)),
                        point(marquee.start.x.max(to.x), marquee.start.y.max(to.y)),
                    );
                    let top = shown.top() + LIST_TOP + geometry.offset;
                    let colors = cx.theme().colors;
                    div()
                        .absolute()
                        .left(shown.left() + geometry.across)
                        .top(top)
                        .w(shown.size.width)
                        .h(shown.size.height)
                        .bg(colors.bex_marquee_fill)
                        .border_1()
                        .border_color(colors.bex_marquee_stroke)
                });
        Some(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(follow)
                .when_some(rectangle, |layer, rectangle| layer.child(rectangle)),
        )
    }
}

fn marquee_start(pointer: &Pointer) -> Point<Pixels> {
    let marquee = pointer.marquee.as_ref();
    marquee.map(|marquee| marquee.start).unwrap_or_default()
}

/// How far the list goes in one frame, down or up: the closer to the edge, the faster.
fn scroll_speed(y: Pixels, bounds: Bounds<Pixels>) -> Pixels {
    let below = y - (bounds.bottom() - SCROLL_EDGE);
    let above = bounds.top() + SCROLL_EDGE - y;
    let speed = |inside: Pixels| (inside / 2.).clamp(px(1.), px(40.));
    if below > px(0.) {
        speed(below)
    } else if above > px(0.) {
        -speed(above)
    } else {
        px(0.)
    }
}

fn follow(tab: &Entity<FilesTab>, window: &mut Window) {
    let moved = tab.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.bubble() {
            moved.update(cx, |tab, cx| tab.pointer_moved(event, window, cx));
        }
    });
    let up = tab.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase.bubble() && event.button == MouseButton::Left {
            up.update(cx, |tab, cx| tab.left_up(event, window, cx));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Lines;

    /// Three cells of 112 x 148 beside each other, and eight items.
    fn grid() -> Geometry {
        Geometry {
            bounds: Bounds::new(point(px(100.), px(50.)), size(px(400.), px(600.))),
            offset: px(0.),
            across: px(0.),
            end: px(4. + 3. * 116. - 4.),
            plan: Plan::plain(Lines::grid(px(96.), px(44. + 3. * 116.), 1.), 8),
        }
    }

    #[test]
    fn a_point_is_in_a_cell_or_in_the_folder() {
        let grid = grid();
        let at = |x: f32, y: f32| grid.row_at(point(px(100. + x), px(52. + y)));
        assert_eq!((at(4., 0.), at(115., 147.)), (Some(0), Some(0)));
        assert_eq!((at(3., 0.), at(117., 5.), at(5., 149.)), (None, None, None));
        assert_eq!((at(120., 0.), at(240., 160.)), (Some(1), Some(5)));
        assert_eq!(at(353., 5.), None, "beside the last one");
        assert_eq!(
            (at(130., 310.), at(240., 310.)),
            (Some(7), None),
            "after the last item"
        );
        for row in 0..8 {
            assert_eq!(grid.row_at(grid.bounds_of(row).center()), Some(row));
        }
    }

    #[test]
    fn a_rectangle_takes_the_cells_it_touches() {
        let grid = grid();
        let rows = |a: (f32, f32), b: (f32, f32)| {
            let at = |(x, y): (f32, f32)| point(px(x), px(y));
            let all: Vec<_> = grid.touched(at(a), at(b)).ranges().flatten().collect();
            let turned: Vec<_> = grid.touched(at(b), at(a)).ranges().flatten().collect();
            assert_eq!(all, turned, "whichever corner it began in");
            all
        };
        assert_eq!(
            rows((117., 10.), (125., 20.)),
            [1],
            "from the space between two"
        );
        assert_eq!(rows((117., 10.), (119., 400.)), [0; 0], "only that space");
        assert_eq!(rows((10., 149.), (300., 151.)), [0; 0]);
        assert_eq!(rows((130., 100.), (300., 200.)), [1, 2, 4, 5]);
        assert_eq!(rows((130., 100.), (300., 400.)), [1, 2, 4, 5, 7]);
        assert_eq!(
            rows((250., 310.), (400., 400.)),
            [0; 0],
            "after the last item"
        );
        assert_eq!(rows((-50., -50.), (900., 900.)), (0..8).collect::<Vec<_>>());
        assert_eq!(rows((360., 0.), (400., 400.)), [0; 0], "beside them");
        let all = grid.touched(point(px(0.), px(0.)), point(px(900.), px(900.)));
        assert_eq!(all.ranges().count(), 1);
        let some = grid.touched(point(px(130.), px(100.)), point(px(300.), px(400.)));
        assert_eq!(
            (some.corner(true, true), some.corner(false, false)),
            (Some(7), Some(1))
        );
    }
}
