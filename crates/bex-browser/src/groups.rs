//! Rows under group headers (ux-spec.md, section 10): where everything is, and what a header does.
//!
//! The groups themselves come with the rows from the model. A [`Plan`] says where they are in the list. A list that is not
//! grouped has a plan too, of one section without a header, so whatever asks where a row is asks the same question.
//!
//! GPUI's `uniform_list` wants everything equally high, so a list with headers is drawn here. Only what is in sight is
//! ever made, as there.

use std::{collections::HashSet, ops::Range, rc::Rc, sync::Arc};

use bex_core::dir::Snapshot;
use bex_ui::{ActiveTheme as _, ControlExt as _, Icon, IconName, TypeExt as _, metrics};
use bex_workbench::{
    MenuEntry, MenuItem, MenuOptions, Placement,
    actions::{ListMove, ListStep},
    show_menu,
};
use gpui::{
    AccessibleAction, AnyElement, App, Bounds, Context, InteractiveElement as _, IntoElement,
    MouseDownEvent, ParentElement as _, Pixels, Point, Role, ScrollStrategy, Size,
    StatefulInteractiveElement as _, Styled as _, Window, container_query, div, point,
    prelude::FluentBuilder as _, px, size,
};

use crate::{
    grid::Lines,
    header::ROW_MARGIN,
    list::{Look, render_row},
    listing::Listing,
    mouse::LIST_TOP,
    shared::Shared,
    tab::FilesTab,
    words,
};

/// Between the chevron, the name and the number of items.
const GAP: Pixels = px(6.);
/// A press left of this is on the chevron.
const CHEVRON_END: Pixels = px(27.);

/// The names of the groups that are closed.
pub(crate) type Closed = Rc<HashSet<Arc<str>>>;

/// One header with its rows, or all rows of a list without headers.
#[derive(Debug)]
pub(crate) struct Section {
    pub name: Arc<str>,
    pub rows: Range<usize>,
    pub closed: bool,
    /// From the top of the first thing in the list.
    top: Pixels,
}

/// Where the headers and the rows are.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub lines: Lines,
    /// From the top down. Never none.
    sections: Rc<[Section]>,
    /// How high a header is. Nothing if there are none.
    header: Pixels,
    height: Pixels,
}

/// Something that the keyboard can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The header of this section.
    Header(usize),
    Row(usize),
}

/// The part of a section that is in sight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub section: usize,
    /// Its header is in sight.
    pub header: bool,
    /// The first row of the section.
    pub from: usize,
    /// Lines of the section.
    pub lines: Range<usize>,
    /// The rows in them.
    pub rows: Range<usize>,
}

impl Plan {
    /// Of so many rows without headers.
    pub fn plain(lines: Lines, rows: usize) -> Self {
        let section = Section {
            name: "".into(),
            rows: 0..rows,
            closed: false,
            top: px(0.),
        };
        Self {
            lines,
            sections: Rc::new([section]),
            header: px(0.),
            height: lines.height * lines.count(rows) as f32,
        }
    }

    pub fn new(snapshot: &Snapshot, lines: Lines, closed: &Closed) -> Self {
        let groups = snapshot.groups().iter();
        Self::of(
            groups.map(|group| (group.name.clone(), group.rows.clone())),
            lines,
            closed,
        )
        .unwrap_or_else(|| Self::plain(lines, snapshot.len()))
    }

    fn of(
        groups: impl Iterator<Item = (Arc<str>, Range<usize>)>,
        lines: Lines,
        closed: &Closed,
    ) -> Option<Self> {
        let mut top = px(0.);
        let sections: Rc<[Section]> = groups
            .map(|(name, rows)| {
                let closed = closed.contains(&name);
                let section = Section {
                    name,
                    closed,
                    top,
                    rows,
                };
                top += lines.header;
                if !closed {
                    top += lines.height * lines.count(section.rows.len()) as f32;
                }
                section
            })
            .collect();
        (!sections.is_empty()).then_some(Self {
            lines,
            sections,
            header: lines.header,
            height: top,
        })
    }

    pub fn is_grouped(&self) -> bool {
        self.header > px(0.)
    }

    /// Of everything together.
    pub fn height(&self) -> Pixels {
        self.height
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The section with a name.
    pub fn named(&self, name: &str) -> Option<usize> {
        let is = |section: &Section| self.is_grouped() && *section.name == *name;
        self.sections.iter().position(is)
    }

    /// The section that a row is in.
    pub fn section_of(&self, row: usize) -> usize {
        let at = self.sections.partition_point(|s| s.rows.end <= row);
        at.min(self.sections.len() - 1)
    }

    /// Where the keyboard is when it is on a row: on the header if the group is closed.
    pub fn stop_of(&self, row: usize) -> Stop {
        let section = self.section_of(row);
        if self.sections[section].closed {
            Stop::Header(section)
        } else {
            Stop::Row(row)
        }
    }

    /// Where the lines of a section begin.
    pub fn body(&self, section: usize) -> Pixels {
        self.sections[section].top + self.header
    }

    fn line_count(&self, section: usize) -> usize {
        let section = &self.sections[section];
        if section.closed {
            0
        } else {
            self.lines.count(section.rows.len())
        }
    }

    /// The top of a row, or of the header it is behind.
    pub fn top_of(&self, row: usize) -> Pixels {
        self.extent(self.stop_of(row)).start
    }

    /// The left edge of a cell.
    pub fn left_of(&self, row: usize) -> Pixels {
        let section = &self.sections[self.section_of(row)];
        self.lines.left_of(row.saturating_sub(section.rows.start))
    }

    /// From the top to the bottom of a header, or of the line a row is in.
    pub fn extent(&self, stop: Stop) -> Range<Pixels> {
        let (top, height) = match stop {
            Stop::Header(section) => (self.sections[section].top, self.header),
            Stop::Row(row) => {
                let section = self.section_of(row);
                let inside = row.saturating_sub(self.sections[section].rows.start);
                let top = self.body(section) + self.lines.top_of(inside);
                (top, self.lines.height)
            }
        };
        top..top + height
    }

    /// The section at a height, and which of its lines. `None` for the line: it is the header.
    pub fn at(&self, y: Pixels) -> Option<(usize, Option<usize>)> {
        if y < px(0.) || y >= self.height {
            return None;
        }
        let section = self.section_at(y);
        let inside = y - self.body(section);
        if inside < px(0.) {
            return Some((section, None));
        }
        let line = (inside / self.lines.height).floor() as usize;
        Some((section, Some(line)))
    }

    /// The last section that begins at a height or above it.
    fn section_at(&self, y: Pixels) -> usize {
        let below = self.sections.partition_point(|s| s.top <= y);
        below.saturating_sub(1)
    }

    /// What is between two heights.
    pub fn pieces(&self, view: Range<Pixels>) -> Vec<Piece> {
        let first = self.section_at(view.start);
        let sections = (first..self.sections.len())
            .take_while(|&at| at == first || self.sections[at].top < view.end);
        sections
            .map(|at| {
                let (body, count) = (self.body(at), self.line_count(at));
                let line = |y: Pixels| ((y - body) / self.lines.height).max(0.);
                let end = (line(view.end).ceil() as usize).min(count);
                let lines = (line(view.start).floor() as usize).min(end)..end;
                let rows = &self.sections[at].rows;
                let inside = self.lines.rows_in(lines.clone(), rows.len());
                Piece {
                    section: at,
                    header: self.is_grouped() && body > view.start,
                    from: rows.start,
                    lines,
                    rows: rows.start + inside.start..rows.start + inside.end,
                }
            })
            .collect()
    }

    /// The next row that is not behind a closed header, below a row or above it.
    pub fn next_shown(&self, row: usize, down: bool) -> Option<usize> {
        let last = self.sections.last()?.rows.end;
        let mut next = row;
        loop {
            next = if down {
                Some(next + 1).filter(|&next| next < last)?
            } else {
                next.checked_sub(1)?
            };
            let section = &self.sections[self.section_of(next)];
            if !section.closed {
                return Some(next);
            }
            next = if down {
                section.rows.end - 1
            } else {
                section.rows.start
            };
        }
    }

    /// The row of a line that is below or above another one.
    fn in_line(&self, section: usize, line: usize, beside: usize) -> Stop {
        let rows = &self.sections[section].rows;
        Stop::Row((rows.start + line * self.lines.per_line + beside).min(rows.end - 1))
    }

    /// What is above or below something: a header, or the line next to it.
    fn neighbour(&self, from: Stop, down: bool) -> Option<Stop> {
        let (section, line, beside) = self.place(from);
        let count = self.line_count(section);
        let header = |section| self.is_grouped().then_some(Stop::Header(section));
        match (line, down) {
            (Some(line), true) if line + 1 < count => Some(self.in_line(section, line + 1, beside)),
            (None, true) if count > 0 => Some(self.in_line(section, 0, 0)),
            (_, true) => header(section + 1).filter(|_| section + 1 < self.sections.len()),
            (Some(0), false) => header(section),
            (Some(line), false) => Some(self.in_line(section, line - 1, beside)),
            (None, false) => {
                let above = section.checked_sub(1)?;
                match self.line_count(above) {
                    0 => header(above),
                    count => Some(self.in_line(above, count - 1, 0)),
                }
            }
        }
    }

    /// The section of something, its line there, and how many are beside it on the left.
    fn place(&self, stop: Stop) -> (usize, Option<usize>, usize) {
        match stop {
            Stop::Header(section) => (section, None, 0),
            Stop::Row(row) => {
                let section = self.section_of(row);
                let inside = row.saturating_sub(self.sections[section].rows.start);
                let per_line = self.lines.per_line;
                (section, Some(inside / per_line), inside % per_line)
            }
        }
    }

    /// What is at a height, below or beside something.
    fn stop_at(&self, y: Pixels, beside: usize) -> Stop {
        let y = y.clamp(px(0.), (self.height - px(1.)).max(px(0.)));
        match self.at(y) {
            Some((section, Some(line))) => self.in_line(section, line, beside),
            Some((section, None)) => Stop::Header(section),
            None => Stop::Header(0),
        }
    }

    /// Where a key leads in a list with headers. `view` is what is in sight. Left and Right stay in their line in Details,
    /// where they are for something else.
    pub fn step(&self, step: ListStep, from: Stop, view: Range<Pixels>) -> Stop {
        const NEARLY: Pixels = px(0.5);
        let at = self.extent(from);
        let beside = self.place(from).2;
        let in_sight = at.start >= view.start - NEARLY && at.end <= view.end + NEARLY;
        let page = view.end - view.start;
        // Whole things only: the last that ends above a height, and the first that begins below one.
        let above = |y: Pixels| {
            let stop = self.stop_at(y - NEARLY, beside);
            let extent = self.extent(stop);
            match extent.end > y + NEARLY && extent.start > px(0.) {
                true => self.stop_at(extent.start - NEARLY, beside),
                false => stop,
            }
        };
        let below = |y: Pixels| {
            let stop = self.stop_at(y + NEARLY, beside);
            let extent = self.extent(stop);
            match extent.start < y - NEARLY {
                true => self.stop_at(extent.end + NEARLY, beside),
                false => stop,
            }
        };
        let or_next = |to: Stop, down: bool| {
            if to == from {
                self.neighbour(from, down).unwrap_or(from)
            } else {
                to
            }
        };
        match step {
            ListStep::Up => self.neighbour(from, false).unwrap_or(from),
            ListStep::Down => self.neighbour(from, true).unwrap_or(from),
            ListStep::Left => match from {
                Stop::Row(row) if row > self.sections[self.section_of(row)].rows.start => {
                    Stop::Row(row - 1)
                }
                from => self.neighbour(from, false).unwrap_or(from),
            },
            ListStep::Right => match from {
                Stop::Row(row) if row + 1 < self.sections[self.section_of(row)].rows.end => {
                    Stop::Row(row + 1)
                }
                Stop::Row(row) => {
                    let next = self.section_of(row) + 1;
                    match next < self.sections.len() {
                        true => Stop::Header(next),
                        false => from,
                    }
                }
                from => self.neighbour(from, true).unwrap_or(from),
            },
            ListStep::First => self.stop_of(0),
            ListStep::Last => {
                let last = self.sections.last().map_or(0, |last| last.rows.end);
                self.stop_of(last.saturating_sub(1))
            }
            ListStep::PageDown => {
                let last = above(view.end);
                match in_sight && self.extent(last).start > at.start {
                    true => last,
                    false => or_next(above(at.start + page), true),
                }
            }
            ListStep::PageUp => {
                let first = below(view.start);
                match in_sight && self.extent(first).start < at.start {
                    true => first,
                    false => or_next(below(at.end - page), false),
                }
            }
        }
    }
}

impl Listing {
    /// Closes groups, or opens them. The header `keep` stays where it is on the screen.
    fn close_groups(&mut self, names: &[Arc<str>], closed: bool, keep: usize) {
        let was = self.plan.extent(Stop::Header(keep)).start;
        let set = Rc::make_mut(&mut self.closed);
        for name in names {
            match closed {
                true => _ = set.insert(name.clone()),
                false => _ = set.remove(name),
            }
        }
        self.arrange();
        let moved = self.plan.extent(Stop::Header(keep)).start - was;
        self.scroll_by(moved);
    }

    /// Opens the group of a row, so that the row can be seen.
    pub fn open_group_of(&mut self, row: usize) {
        if let Stop::Header(section) = self.plan.stop_of(row) {
            let name = self.plan.sections()[section].name.clone();
            self.close_groups(&[name], false, section);
        }
    }

    /// What the keyboard is on. In a closed group that is its header.
    pub fn focused_stop(&self) -> Option<Stop> {
        if let Some(name) = &self.header
            && let Some(section) = self.plan.named(name)
        {
            return Some(Stop::Header(section));
        }
        let row = self.selection.focused_row(&self.snapshot)?;
        Some(self.plan.stop_of(row))
    }

    /// The header that the keyboard is on.
    pub fn focused_header(&self) -> Option<usize> {
        if !self.plan.is_grouped() || (self.header.is_none() && self.closed.is_empty()) {
            return None; // the common case, without looking for the row
        }
        match self.focused_stop()? {
            Stop::Header(section) => Some(section),
            Stop::Row(_) => None,
        }
    }

    /// Whether every item of a group is selected.
    fn is_group_selected(&self, section: usize) -> bool {
        let rows = self.plan.sections()[section].rows.clone();
        rows.len() <= self.selection.len()
            && self.snapshot.slots()[rows]
                .iter()
                .all(|&slot| self.selection.contains(slot))
    }

    /// Puts the list where it was asked to go, but not beyond its ends, and says where that is. `uniform_list` does this
    /// for itself.
    fn settle_scroll(&self, room: Size<Pixels>, width: Pixels, below: Pixels) -> Point<Pixels> {
        let height = room.height - LIST_TOP - below;
        let mut state = self.scroll.0.borrow_mut();
        let asked = state.deferred_scroll_to_item.take().is_some();
        state.last_item_size = Some(gpui::ItemSize {
            item: size(room.width, height),
            contents: size(width, self.plan.height()),
        });
        let handle = state.base_handle.clone();
        let offset = handle.offset();
        let mut scrolled = -offset.y;
        if let Some((stop, strategy)) = self.aim().filter(|_| asked) {
            let at = self.plan.extent(stop);
            // With the first line of a group comes its header, which would be missed on the way up.
            let first = match stop {
                Stop::Row(row) => {
                    let section = self.plan.section_of(row);
                    let body = self.plan.body(section);
                    if at.start <= body {
                        self.plan.extent(Stop::Header(section)).start
                    } else {
                        at.start
                    }
                }
                Stop::Header(_) => at.start,
            };
            let is_above = at.start < scrolled || (first <= px(0.) && scrolled > px(0.));
            let is_below = at.end > scrolled + height;
            if is_above || is_below {
                scrolled = match strategy {
                    ScrollStrategy::Center => (at.start + at.end - height) / 2.,
                    _ if is_above => first,
                    _ => at.end - height,
                };
            }
        }
        let most = point(
            (width - room.width).max(px(0.)),
            (self.plan.height() - height).max(px(0.)),
        );
        let offset = point(
            offset.x.clamp(-most.x, px(0.)),
            -scrolled.clamp(px(0.), most.y),
        );
        handle.set_offset(offset);
        offset
    }
}

impl FilesTab {
    /// The list with its headers, in Details and as icons.
    pub(crate) fn render_groups(&self, look: Look, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tab = cx.entity();
        container_query(move |room, window, cx| {
            tab.update(cx, |tab, cx| tab.groups_in(room, look, window, cx))
        })
    }

    fn groups_in(
        &mut self,
        room: Size<Pixels>,
        look: Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The header has found out since how much room there is.
        let look = look.with_columns(&self.columns);
        let is_grid = self
            .shown()
            .is_some_and(|listing| listing.lines.cells.is_some());
        if is_grid {
            self.list_width = room.width;
            let lines = self.shown().map(|now| self.lines_for(&now.view, cx));
            if let Some((listing, lines)) = self.shown_mut().zip(lines) {
                listing.lay_out(lines);
            }
        }
        let Some(listing) = self.shown() else {
            return div().into_any_element();
        };
        let width = if is_grid {
            room.width
        } else {
            room.width.max(look.needed)
        };
        // The last row ends above the bar at the bottom.
        let below = if width > room.width {
            metrics::SCROLLBAR_LANE
        } else {
            px(0.)
        };
        let offset = listing.settle_scroll(room, width, below);
        let plan = listing.plan.clone();
        let handle = listing.scroll.0.borrow().base_handle.clone();
        let focused = listing.focused_header();
        // From the top of the list on the screen to the first header.
        let start = LIST_TOP + offset.y;
        let pieces = plan.pieces(-start..room.height - start);
        let filled: Vec<bool> = pieces
            .iter()
            .map(|piece| {
                let closed = plan.sections()[piece.section].closed;
                closed && listing.is_group_selected(piece.section)
            })
            .collect();
        let bodies = if is_grid {
            self.render_lines(&pieces, plan.lines, &look, window, cx)
        } else {
            let ranges: Vec<_> = pieces.iter().map(|piece| piece.rows.clone()).collect();
            let mut rows = self.rows_in_view(&ranges, cx).into_iter();
            let each = pieces.iter().map(|piece| {
                rows.by_ref()
                    .take(piece.rows.len())
                    .map(|(row, state, renaming)| render_row(&row, state, renaming, &look, cx))
                    .collect()
            });
            each.collect()
        };
        let mut children = Vec::with_capacity(pieces.len() * 2);
        // As wide as the rows, but never wider than what is in sight.
        let across = room.width - ROW_MARGIN - metrics::LIST_MARGIN_END;
        let across = if is_grid {
            across
        } else {
            across.min(look.width)
        };
        for ((piece, body), filled) in pieces.iter().zip(bodies).zip(filled) {
            let lines_from = start + plan.body(piece.section);
            // Before its rows, because that is the order a screen reader reads them in.
            if piece.header {
                let is_focused = focused == Some(piece.section);
                let section = &plan.sections()[piece.section];
                let header = render_header(section, is_focused, filled, &look, cx)
                    .absolute()
                    .top(lines_from - plan.header)
                    .left(ROW_MARGIN)
                    .w(across)
                    .h(plan.header);
                children.push(header.into_any_element());
            }
            if !body.is_empty() {
                let body = div()
                    .absolute()
                    .top(lines_from + plan.lines.height * piece.lines.start as f32)
                    .left(offset.x)
                    .w(width)
                    .flex()
                    .flex_col()
                    .children(body);
                children.push(body.into_any_element());
            }
        }
        // What is in sight stands in a layer that moves against the scrolling, so that its places are small numbers: those
        // of the last rows of a million would be rounded by a pixel or two.
        div()
            .id("files.rows")
            .size_full()
            .overflow_y_scroll()
            .when(!is_grid, |list| list.overflow_x_scroll())
            .track_scroll(&handle)
            // One line of the wheel is one row.
            .line_height(cx.theme().sizes.row_height)
            .child(
                div()
                    .flex_none()
                    .relative()
                    .w(width)
                    .h(LIST_TOP + plan.height() + below)
                    .child(
                        div()
                            .absolute()
                            .top(-offset.y)
                            .left(-offset.x)
                            .w(room.width)
                            .h(room.height)
                            .children(children),
                    ),
            )
            .into_any_element()
    }

    /// The header at a point of the window.
    pub(crate) fn header_at(&self, at: Point<Pixels>) -> Option<usize> {
        self.geometry()?.header_at(at)
    }

    /// The left button went down on a header. The chevron opens and closes; the rest selects what is in the group, and
    /// opens and closes with the second click.
    pub(crate) fn header_down(
        &mut self,
        section: usize,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.pointer.press = None;
        self.second_click = None;
        let left = self.geometry().map_or(px(0.), |geometry| geometry.left());
        let (control, shift) = (event.modifiers.control, event.modifiers.shift);
        let second = event.click_count == 2 && !control && !shift;
        if event.position.x - left < CHEVRON_END || second {
            return self.toggle_group(section, cx);
        }
        match (control, shift) {
            (true, false) => self.toggle_items(section, cx),
            (true, true) => self.go_to_header(section, ListMove::AddRange, cx),
            (false, true) => self.go_to_header(section, ListMove::Extend, cx),
            (false, false) => self.go_to_header(section, ListMove::Select, cx),
        }
    }

    /// The right button went down on a header: its items are what the keyboard would be on.
    pub(crate) fn header_right_down(&mut self, section: usize, cx: &mut Context<Self>) {
        let selected = self
            .ready()
            .is_some_and(|listing| listing.is_group_selected(section));
        let how = if selected {
            ListMove::FocusOnly
        } else {
            ListMove::Select
        };
        self.go_to_header(section, how, cx);
    }

    fn toggle_group(&mut self, section: usize, cx: &mut Context<Self>) {
        let closed = self.ready().and_then(|listing| {
            let section = listing.plan.sections().get(section)?;
            Some(section.closed)
        });
        if let Some(closed) = closed {
            self.set_group_closed(section, !closed, cx);
        }
    }

    fn set_group_closed(&mut self, section: usize, closed: bool, cx: &mut Context<Self>) {
        self.hide_tip(cx);
        let Some(listing) = self.ready_mut() else {
            return;
        };
        if let Some(name) = listing.plan.sections().get(section).map(|s| s.name.clone()) {
            listing.close_groups(&[name], closed, section);
        }
        cx.notify();
    }

    /// "Collapse all groups" and "Expand all groups".
    fn close_all_groups(&mut self, section: usize, closed: bool, cx: &mut Context<Self>) {
        self.hide_tip(cx);
        let Some(listing) = self.ready_mut() else {
            return;
        };
        let sections = listing.plan.sections();
        let names: Vec<_> = sections
            .iter()
            .map(|section| section.name.clone())
            .collect();
        if section < names.len() {
            listing.close_groups(&names, closed, section);
        }
        cx.notify();
    }

    /// Enter on a header. Returns whether the keyboard was on one.
    pub(crate) fn toggle_focused_group(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(section) = self.ready().and_then(Listing::focused_header) else {
            return false;
        };
        self.keep_on_header(section);
        self.toggle_group(section, cx);
        true
    }

    /// Left and Right on a header. Returns whether that was all: Right on an open group goes on to its first item.
    pub(crate) fn turn_header(&mut self, right: bool, cx: &mut Context<Self>) -> bool {
        let Some(listing) = self.ready() else {
            return false;
        };
        let Some(section) = listing.focused_header() else {
            return false;
        };
        let closed = listing.plan.sections()[section].closed;
        if right && !closed {
            return false;
        }
        self.keep_on_header(section);
        if closed == right {
            self.set_group_closed(section, !right, cx);
        }
        self.show_stop(Stop::Header(section));
        true
    }

    /// The keyboard may be on the header only because its group is closed. It stays there when the group opens.
    fn keep_on_header(&mut self, section: usize) {
        if let Some(listing) = self.ready_mut() {
            let section = listing.plan.sections().get(section);
            listing.header = section.map(|section| section.name.clone());
        }
    }

    /// The keyboard or a click goes to a header, which stands for all items of its group.
    pub(crate) fn go_to_header(&mut self, section: usize, how: ListMove, cx: &mut Context<Self>) {
        let Some(listing) = self.ready() else {
            return;
        };
        let Some(Section { rows, closed, .. }) = listing.plan.sections().get(section) else {
            return;
        };
        let (rows, closed) = (rows.clone(), *closed);
        self.change_selection(cx, |selection, snapshot| match how {
            ListMove::Select => {
                selection.select(snapshot, rows.start);
                selection.set_rows(snapshot, rows, true);
            }
            ListMove::FocusOnly => selection.focus_row(snapshot, rows.start),
            ListMove::Extend | ListMove::AddRange => {
                let anchor = selection.anchor().and_then(|slot| snapshot.row_of(slot));
                let anchor = anchor.or_else(|| selection.focused_row(snapshot));
                let from_above = anchor.is_none_or(|anchor| anchor <= rows.start);
                // An open header on the way down has nothing to add yet: its items are the next steps.
                let to = match (from_above, closed) {
                    (false, _) => rows.start,
                    (true, true) => rows.end - 1,
                    (true, false) => rows.start.saturating_sub(1).max(anchor.unwrap_or(0)),
                };
                if how == ListMove::Extend {
                    selection.extend_to(snapshot, to);
                } else {
                    selection.add_range_to(snapshot, to);
                }
            }
        });
        self.keep_on_header(section);
        self.show_stop(Stop::Header(section));
    }

    /// Ctrl and a click or Space on a header: selects all of its items, or none if all are.
    pub(crate) fn toggle_items(&mut self, section: usize, cx: &mut Context<Self>) {
        let Some(listing) = self.ready() else {
            return;
        };
        let Some(rows) = listing.plan.sections().get(section).map(|s| s.rows.clone()) else {
            return;
        };
        let selects = !listing.is_group_selected(section);
        self.change_selection(cx, |selection, snapshot| {
            selection.add(snapshot, rows.start);
            selection.set_rows(snapshot, rows, selects);
        });
        self.keep_on_header(section);
        self.show_stop(Stop::Header(section));
    }

    /// Space on a header. `None` if the keyboard is on none, and otherwise whether that was all.
    pub(crate) fn space_on_header(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        let listing = self.ready()?;
        let section = listing.focused_header()?;
        if listing.is_group_selected(section) {
            return Some(false);
        }
        self.toggle_items(section, cx);
        Some(true)
    }

    /// Scrolls just as far as it takes to see something.
    pub(crate) fn show_stop(&self, stop: Stop) {
        if let Some(listing) = &self.listing {
            listing.scroll_to_stop(stop, ScrollStrategy::Nearest);
        }
    }

    /// Where a header is in the window, for a menu that opens at it.
    pub(crate) fn header_bounds(&self, section: usize) -> Option<Bounds<Pixels>> {
        Some(self.geometry()?.header_bounds(section))
    }

    /// The menu of a header, at [`menu_at`](Self::menu_at).
    pub(crate) fn open_group_menu(
        &mut self,
        section: usize,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = |id: &'static str, name: &'static str, closed: bool| -> MenuEntry {
            let tab = cx.weak_entity();
            MenuItem::new(id, name)
                .on_choose(move |_, cx| {
                    tab.update(cx, |tab, cx| tab.close_all_groups(section, closed, cx))
                        .ok();
                })
                .into()
        };
        let entries = vec![
            entry("collapsegroups", "Collapse all groups", true),
            entry("expandgroups", "Expand all groups", false),
        ];
        let options = MenuOptions {
            name: "Context menu".into(),
            placement: Placement::At(self.menu_at),
            by_keyboard,
        };
        window.defer(cx, move |window, cx| {
            show_menu(entries, options, window, cx);
        });
    }

    /// Yesterday's "Today" is another group. Nobody waits for midnight: this is called where the list is looked at again.
    pub(crate) fn group_by_today(&mut self, cx: &App) {
        if self.behind.is_some() {
            return;
        }
        let Some(listing) = self.listing.as_ref() else {
            return;
        };
        let grouping = listing.snapshot.view().group;
        let Some(mut grouping) = grouping else {
            return;
        };
        if let bex_core::dir::GroupBy::Modified(days) = &mut grouping.by {
            let today = Shared::of(cx).services.platform.format.days();
            if std::mem::replace(days, today) != today {
                let search = self.search.as_deref().filter(|_| listing.tally.is_none());
                let options = crate::tab::view_options(&listing.view, search, cx);
                listing.dir.set_view(options);
            }
        }
    }
}

fn render_header(
    section: &Section,
    focused: bool,
    filled: bool,
    look: &Look,
    cx: &Context<FilesTab>,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let colors = theme.colors;
    let count = section.rows.len() as u64;
    let format = &Shared::of(cx).services.platform.format;
    let label = format!("{}, {}", section.name, words::items(count));
    let chevron = if section.closed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    // A screen reader presses it, opens it or closes it. The mouse is heard by the list.
    let turn = |to: Option<bool>| {
        let (tab, name) = (cx.weak_entity(), section.name.clone());
        move |_: Option<&_>, _: &mut Window, cx: &mut App| {
            tab.update(cx, |tab, cx| {
                let listing = tab.ready();
                let Some(at) = listing.and_then(|listing| listing.plan.named(&name)) else {
                    return;
                };
                match to {
                    Some(closed) => tab.set_group_closed(at, closed, cx),
                    None => tab.toggle_group(at, cx),
                }
            })
            .ok();
        }
    };
    let hover = match (filled, look.active) {
        (false, _) => colors.subtle_fill_color_secondary,
        (true, true) => colors.bex_selection_fill_hover,
        (true, false) => colors.bex_selection_fill_inactive,
    };
    div()
        .control(format!("files.group:{}", section.name), Role::Button, label)
        .aria_expanded(!section.closed)
        .on_a11y_action(AccessibleAction::Click, turn(None))
        .on_a11y_action(AccessibleAction::Expand, turn(Some(false)))
        .on_a11y_action(AccessibleAction::Collapse, turn(Some(true)))
        .when(focused, |header| header.aria_active_descendant())
        .flex()
        .items_center()
        .gap(GAP)
        .px(metrics::SPACE_S)
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .when(filled, |header| header.bg(look.fill(cx)))
        .hover(move |style| style.bg(hover))
        .type_group_label(&theme.fonts)
        .text_color(colors.text_fill_color_primary)
        .child(Icon::new(chevron).size(metrics::CHEVRON_SIZE))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(gpui::SharedString::from(section.name.to_string())),
        )
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::NORMAL)
                .text_color(colors.text_fill_color_secondary)
                .child(format.number(count)),
        )
        .when(focused && look.ring, |header| {
            header.child(look.ring_frame(cx))
        })
}
