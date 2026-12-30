//! Moving a row to another place in its section with the mouse, and dropping folders between two rows.
//!
//! A line shows the place. Nothing else moves before the button comes up: the rows are also what files are dropped on, and
//! they would run away from the pointer.

use std::time::{Duration, Instant};

use bex_core::Location;
use bex_ui::{ActiveTheme as _, Elevation, ElevationExt as _, Icon, Label, metrics, motion};
use gpui::{
    App, Context, DispatchPhase, Div, DragMoveEvent, ExternalPaths, InteractiveElement as _,
    IntoElement, KeystrokeEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Point, SharedString, Styled as _, Subscription, WeakEntity, Window, canvas, div, point,
    prelude::FluentBuilder as _, px,
};

use super::{NavigationPane, Row};
use crate::registry::{Registry, set_nav_gap};

/// How far the pointer goes before a press is a drag, as in Windows.
const THRESHOLD: Pixels = px(4.);
/// How far beside the pane, or above and below the section, the pointer can be and still hold the row in it.
const REACH: Pixels = px(24.);
/// So close to the top or the bottom of the pane it scrolls.
const SCROLL_EDGE: Pixels = px(24.);
/// The fastest it scrolls, in pixels per second.
const SCROLL_SPEED: f32 = 700.;
/// A step of scrolling is no longer than this, however long ago the last one was.
const SCROLL_STEP: Duration = Duration::from_millis(50);
/// How thick the line is that shows the place.
const LINE: Pixels = px(2.);

/// A row that is held with the mouse.
pub(super) struct RowDrag {
    id: SharedString,
    press: Point<Pixels>,
    pointer: Point<Pixels>,
    /// From the top of the row to the pointer.
    grip: Pixels,
    /// Takes Esc before anything else does. There once the pointer has gone far enough.
    held: Option<Subscription>,
}

/// A row on its way to its place.
pub(super) struct Slide {
    id: SharedString,
    /// How far from its place it started.
    from: Pixels,
    started: Instant,
    /// It is the one that was held.
    was_held: bool,
}

/// A place between two rows.
#[derive(Clone, PartialEq)]
struct Gap {
    /// The row below it. Without one it is the end of those that can be moved.
    before: Option<usize>,
    /// Where the line is, from the top of the content.
    y: Pixels,
}

/// What a drag of files or of a row knows about this pane.
#[derive(Default)]
pub(super) struct Dragging {
    row: Option<RowDrag>,
    slides: Vec<Slide>,
    /// The button that comes up next ends a drag, and is no click.
    was_drag: bool,
    /// Between which rows the pointer is with files.
    files: Option<Pixels>,
    /// The line is shown there: somebody takes them.
    line: Option<Pixels>,
    scrolled: Option<Instant>,
}

/// The pointer is with files between two rows of a section that takes folders. For the crate that receives the drags of a
/// window: see [`crate::nav_gap`].
#[derive(Clone)]
pub struct NavGap {
    /// The place of the row below. Without one it is the end of the rows that can be moved.
    pub before: Option<Location>,
    pane: WeakEntity<NavigationPane>,
}

impl NavGap {
    /// Shows the line there, or doesn't because these files can't be dropped.
    pub fn show(&self, takes: bool, cx: &mut App) {
        self.pane
            .update(cx, |pane, cx| {
                let line = pane.dragging.files.filter(|_| takes);
                if pane.dragging.line != line {
                    pane.dragging.line = line;
                    cx.notify();
                }
            })
            .ok();
    }
}

/// The rows of a section that can be moved, each with what is open inside it.
struct Movable {
    /// Their indexes.
    rows: Vec<usize>,
    /// Where the last one ends.
    end: Pixels,
    /// The section from its header to its last row.
    section: std::ops::Range<Pixels>,
}

impl Movable {
    fn of(rows: &[Row], section: usize) -> Option<Self> {
        let mut inside = (0..rows.len()).filter(|index| rows[*index].section == section);
        let header = inside.next()?;
        let mut last = header;
        let mut found = Self {
            rows: Vec::new(),
            end: rows[header].bottom(),
            section: rows[header].top..rows[header].bottom(),
        };
        let mut is_inside_movable = false;
        for index in inside {
            let row = &rows[index];
            if row.level == rows[header].level + 1 {
                is_inside_movable = row.node.movable;
            }
            if row.node.movable {
                found.rows.push(index);
            }
            if is_inside_movable {
                found.end = row.bottom();
            }
            last = index;
        }
        found.section.end = rows[last].bottom();
        Some(found)
    }

    fn gap(&self, rows: &[Row], at: usize) -> Gap {
        let before = self.rows.get(at).copied();
        Gap {
            before,
            y: before.map_or(self.end, |before| rows[before].top),
        }
    }
}

impl NavigationPane {
    pub(super) fn is_dragging_row(&self) -> bool {
        let row = self.dragging.row.as_ref();
        row.is_some_and(|row| row.held.is_some())
    }

    /// Whether the click that has just arrived is only the end of a drag.
    pub(super) fn ends_drag(&mut self) -> bool {
        std::mem::take(&mut self.dragging.was_drag)
    }

    pub(super) fn press_row(&mut self, row: &Row, at: Point<Pixels>) {
        self.dragging.was_drag = false;
        self.dragging.row = row.node.movable.then(|| RowDrag {
            id: row.node.id.clone(),
            press: at,
            pointer: at,
            grip: self.in_content(at.y) - row.top,
            held: None,
        });
    }

    fn in_content(&self, y: Pixels) -> Pixels {
        y - self.scroll.bounds().top() - self.scroll.offset().y
    }

    fn drag_row(&mut self, to: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = &mut self.dragging.row else {
            return;
        };
        row.pointer = to;
        if row.held.is_none() {
            let moved = to - row.press;
            if moved.x.abs().max(moved.y.abs()) < THRESHOLD {
                return;
            }
            let (pane, of) = (cx.weak_entity(), window.window_handle());
            let escape = move |event: &KeystrokeEvent, window: &mut Window, cx: &mut App| {
                if event.keystroke.key == "escape" && window.window_handle() == of {
                    cx.stop_propagation();
                    pane.update(cx, |pane, cx| pane.let_go(None, cx)).ok();
                }
            };
            row.held = Some(cx.intercept_keystrokes(escape));
        }
        cx.notify();
    }

    /// Where the held row would go now.
    fn target(&self, rows: &[Row]) -> Option<Gap> {
        let row = self
            .dragging
            .row
            .as_ref()
            .filter(|row| row.held.is_some())?;
        let section = rows.iter().find(|other| other.node.id == row.id)?.section;
        let bounds = self.scroll.bounds();
        let (x, y) = (row.pointer.x, row.pointer.y);
        let is_near = x >= bounds.left() - REACH
            && x <= bounds.right() + REACH
            && y >= bounds.top() - REACH
            && y <= bounds.bottom() + REACH;
        let movable = Movable::of(rows, section).filter(|_| is_near)?;
        let y = self.in_content(y.clamp(bounds.top(), bounds.bottom()));
        if y < movable.section.start - REACH || y > movable.section.end + REACH {
            return None;
        }
        let ends = movable.rows.iter().skip(1).map(|next| rows[*next].top);
        let ends = ends.chain([movable.end]);
        let middles = (movable.rows.iter())
            .zip(ends)
            .map(|(row, end)| (rows[*row].top + end) / 2.);
        let above = middles.filter(|middle| *middle <= y).count();
        Some(movable.gap(rows, above))
    }

    /// Where the picture of the held row is.
    fn lifted_top(&self, row: &RowDrag, height: Pixels) -> Pixels {
        let top = -self.scroll.offset().y;
        let lowest = (top + self.scroll.bounds().size.height - height).max(top);
        (self.in_content(row.pointer.y) - row.grip).clamp(top, lowest)
    }

    /// Ends the drag, with the row at its new place if there is one.
    fn let_go(&mut self, to: Option<Gap>, cx: &mut Context<Self>) {
        let Some(row) = self.dragging.row.take() else {
            return;
        };
        if row.held.is_none() {
            return;
        }
        self.dragging.was_drag = true;
        self.dragging.scrolled = None;
        cx.notify();
        let before = self.rows(cx);
        let Some(from) = before.iter().find(|other| other.node.id == row.id) else {
            return;
        };
        let lifted = self.lifted_top(&row, from.height);
        if let Some(to) = to {
            let below = to.before.map(|below| before[below].node.id.clone());
            let section = Registry::get(cx).nav_sections[from.section].1.clone();
            section.move_row(&row.id, below.as_ref(), cx);
            self.rows = None;
        }
        if cx.reduce_motion() {
            return;
        }
        let started = cx.background_executor().now();
        let now = self.rows(cx);
        let slides = now.iter().filter_map(|new| {
            let was_held = new.node.id == row.id;
            let is_it = |old: &&Row| old.node.id == new.node.id && old.section == new.section;
            let old = if was_held {
                lifted
            } else {
                before.iter().find(is_it)?.top
            };
            (old != new.top).then(|| Slide {
                id: new.node.id.clone(),
                from: old - new.top,
                started,
                was_held,
            })
        });
        self.dragging.slides = slides.collect();
    }

    /// How far a row still is from its place, and whether it is the one that was held.
    pub(super) fn slide(&self, id: &SharedString, now: Instant) -> Option<(Pixels, bool)> {
        let slide = self.dragging.slides.iter().find(|slide| slide.id == *id)?;
        let gone = now.saturating_duration_since(slide.started);
        let t = gone.as_secs_f32() / motion::DURATION_MOVE.as_secs_f32();
        // What was in the hand is let go and settles. The others make room.
        let way = match slide.was_held {
            true => motion::ease_out(t),
            false => motion::ease_in_out(t),
        };
        (t < 1.).then(|| (slide.from * (1. - way), slide.was_held))
    }

    /// Scrolls and slides as far as it is time to, before the rows are drawn.
    pub(super) fn go_on_dragging(
        &mut self,
        rows: &[Row],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx.has_active_drag() {
            self.dragging.line = None;
        }
        let now = cx.background_executor().now();
        self.dragging
            .slides
            .retain(|slide| now.saturating_duration_since(slide.started) < motion::DURATION_MOVE);
        if !self.dragging.slides.is_empty() {
            window.request_animation_frame();
        }
        let held = self.dragging.row.as_ref().filter(|row| row.held.is_some());
        let Some((held, id)) = held.map(|row| (row.pointer.y, row.id.clone())) else {
            return;
        };
        let Some(row) = rows.iter().find(|row| row.node.id == id) else {
            // It was unpinned meanwhile.
            self.dragging.row = None;
            return;
        };
        // No further than the section goes.
        if let Some(movable) = Movable::of(rows, row.section)
            && self.target(rows).is_some()
            && self.scroll_at_edge(held, Some(movable.section), now)
        {
            window.request_animation_frame();
        } else {
            self.dragging.scrolled = None;
        }
    }

    /// Scrolls if the pointer is close to the top or the bottom. Returns whether it goes on.
    fn scroll_at_edge(
        &mut self,
        pointer: Pixels,
        within: Option<std::ops::Range<Pixels>>,
        now: Instant,
    ) -> bool {
        let bounds = self.scroll.bounds();
        let above = bounds.top() + SCROLL_EDGE - pointer;
        let below = pointer - (bounds.bottom() - SCROLL_EDGE);
        let depth = if below > Pixels::ZERO {
            below
        } else {
            -above.max(Pixels::ZERO)
        };
        if depth == Pixels::ZERO {
            self.dragging.scrolled = None;
            return false;
        }
        let last = self.dragging.scrolled.replace(now).unwrap_or(now);
        let time = now.saturating_duration_since(last).min(SCROLL_STEP);
        let speed = (depth / SCROLL_EDGE).clamp(-1., 1.) * SCROLL_SPEED;
        let hidden = self.scroll.max_offset().y.abs();
        let (first, last) = match within {
            Some(part) => (part.start.min(hidden), part.end - bounds.size.height),
            None => (Pixels::ZERO, hidden),
        };
        let offset = self.scroll.offset();
        let old = -offset.y;
        let new = old + px(speed * time.as_secs_f32());
        // What is beyond the section already stays there.
        let new = match depth > Pixels::ZERO {
            true => new.min(last.min(hidden).max(old)),
            false => new.max(first.min(old)),
        };
        self.scroll.set_offset(point(offset.x, -new));
        match depth > Pixels::ZERO {
            true => new < last.min(hidden),
            false => new > first,
        }
    }

    /// Files are dragged over the window.
    pub(super) fn files_dragged(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        cx: &mut Context<Self>,
    ) {
        let at = event.event.position;
        let mut gap = None;
        let rows = self.rows(cx);
        if event.bounds.contains(&at) {
            // Windows reports a drag that rests, too.
            let now = cx.background_executor().now();
            if self.scroll_at_edge(at.y, None, now) {
                cx.notify();
            }
            gap = self.gap_at(self.in_content(at.y), &rows);
        } else {
            self.dragging.scrolled = None;
        }
        self.dragging.files = gap.as_ref().map(|gap| gap.y);
        match gap {
            Some(gap) => {
                let before = gap
                    .before
                    .and_then(|before| rows[before].node.location.clone());
                let pane = cx.weak_entity();
                set_nav_gap(NavGap { before, pane }, cx);
            }
            None if self.dragging.line.take().is_some() => cx.notify(),
            None => {}
        }
    }

    /// The place between two rows at this height: a quarter of a row on both sides of where they meet. The half in the
    /// middle of a row is the folder itself, which gets the files.
    fn gap_at(&self, y: Pixels, rows: &[Row]) -> Option<Gap> {
        let headers = rows.iter().filter(|row| row.node.takes_folders);
        for header in headers {
            let movable = Movable::of(rows, header.section)?;
            if y >= header.top && y < header.bottom() {
                return Some(Gap {
                    y: header.bottom(),
                    ..movable.gap(rows, 0)
                });
            }
            let near = self.row_height / 4.;
            let gaps = (0..=movable.rows.len()).map(|at| movable.gap(rows, at));
            if let Some(gap) = gaps.into_iter().find(|gap| (y - gap.y).abs() < near) {
                return Some(gap);
            }
        }
        None
    }

    /// The line between two rows, and the row that is held.
    pub(super) fn render_drag(&self, rows: &[Row], cx: &App) -> Vec<Div> {
        let theme = cx.theme();
        let right = self.right_space();
        let target = self.target(rows).map(|gap| gap.y).or(self.dragging.line);
        let mut drawn = Vec::new();
        if let Some(y) = target {
            drawn.push(
                div()
                    .debug_selector(|| "nav.line".into())
                    .absolute()
                    .top(y - LINE / 2.)
                    .left(metrics::SPACE_S)
                    .right(right)
                    .h(LINE)
                    .rounded(LINE / 2.)
                    .bg(theme.colors.accent_fill_color_default),
            );
        }
        // Without animations only the line moves.
        if let Some(held) = self.dragging.row.as_ref().filter(|row| row.held.is_some())
            && let Some(row) = rows.iter().find(|row| row.node.id == held.id)
            && !cx.reduce_motion()
        {
            // Only as wide as the name: the line is often right behind it, and shows on both sides. The icon is above that of
            // the row, which has its chevron before it.
            let icon = metrics::SPACE_XS + row.indent() + metrics::ICON_SIZE + metrics::SPACE_S;
            let lifted = div()
                .debug_selector(|| "nav.lifted".into())
                .max_w_full()
                .h_full()
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .px(metrics::SPACE_S)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .bg(theme.colors.solid_background_fill_color_tertiary)
                .text_color(theme.colors.text_fill_color_primary)
                .elevation(Elevation::Flyout, &theme)
                .when_some(row.node.icon.clone(), |lifted, icon| {
                    lifted.child(Icon::new(icon))
                })
                .child(div().min_w_0().child(Label::new(row.node.name.clone())));
            drawn.push(
                div()
                    .absolute()
                    .top(self.lifted_top(held, row.height))
                    .left(metrics::SPACE_XS + icon - metrics::SPACE_S)
                    .right(right + metrics::SPACE_XL)
                    .h(row.height)
                    .flex()
                    .child(lifted),
            );
        }
        drawn
    }

    /// Whether this row is the one in the hand. Its place stays, faded.
    pub(super) fn is_held(&self, id: &SharedString) -> bool {
        self.is_dragging_row() && self.dragging.row.as_ref().is_some_and(|row| row.id == *id)
    }

    /// Follows the pointer while a row is held, wherever it goes. It listens also while nothing is held: a quick hand
    /// presses and moves before the frame that could add the listeners.
    pub(super) fn track_drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = cx.weak_entity();
        let held = move |phase, cx: &App| {
            let pane = pane.upgrade()?;
            let is_pressed = pane.read(cx).dragging.row.is_some();
            (phase == DispatchPhase::Capture && is_pressed).then_some(pane)
        };
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event({
                    let held = held.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        let Some(pane) = held(phase, cx) else { return };
                        pane.update(cx, |pane, cx| match event.pressed_button {
                            Some(MouseButton::Left) => pane.drag_row(event.position, window, cx),
                            // The button came up outside the window.
                            _ => pane.let_go(None, cx),
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if event.button == MouseButton::Left
                        && let Some(pane) = held(phase, cx)
                    {
                        pane.update(cx, |pane, cx| {
                            pane.drag_row(event.position, window, cx);
                            let rows = pane.rows(cx);
                            let to = pane.target(&rows);
                            pane.let_go(to, cx);
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Alt+Shift+Up and Down: the row with the keyboard goes one place up or down.
    pub(super) fn move_focused(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let Some(index) = self.focused_index(&rows) else {
            return;
        };
        let Some(movable) = Movable::of(&rows, rows[index].section) else {
            return;
        };
        let Some(at) = movable.rows.iter().position(|row| *row == index) else {
            return;
        };
        if (down && at + 1 == movable.rows.len()) || (!down && at == 0) {
            return;
        }
        let below = movable.rows.get(if down { at + 2 } else { at - 1 });
        let below = below.map(|below| rows[*below].node.id.clone());
        let section = Registry::get(cx).nav_sections[rows[index].section]
            .1
            .clone();
        section.move_row(&rows[index].node.id, below.as_ref(), cx);
        self.rows = None;
        let rows = self.rows(cx);
        self.reveal_focused(&rows);
        cx.notify();
    }
}
