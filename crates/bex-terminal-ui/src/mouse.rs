//! The mouse: selecting, links, the wheel, and programs that want to know about it.

use std::time::Duration;

use bex_core::{Location, Name, path::LocalPath, worker::Worker};
use bex_term::{
    At, Link, LinkTarget, Modes, PathGuess, Scroll, Select,
    keys::{self, Mods},
    mouse::{self, Button, MouseEvent},
};
use bex_ui::metrics;
use futures::channel::oneshot;
use gpui::{
    Context, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, Task, Window,
};

use crate::{input::mods, tab::TerminalTab};

/// While the pointer is outside of the terminal in a drag, it scrolls this often.
const DRAG_SCROLL: Duration = Duration::from_millis(50);
/// Lines that one notch of the wheel is worth, where Windows says how many lines it moves.
const LINES_OF_A_NOTCH: f32 = 3.;

#[derive(Default)]
pub struct Mouse {
    held: Held,
    /// The link under the pointer, while Ctrl is held.
    pub link: Option<Link>,
    /// What the wheel has moved and is less than a line.
    wheel: f32,
}

/// What the button that is down does.
#[derive(Default)]
enum Held {
    #[default]
    Nothing,
    /// The selection follows the pointer.
    Selecting {
        pointer: Point<Pixels>,
        scrolling: Option<Task<()>>,
    },
    /// The program is told about it. The cell is the last one it heard of.
    Reported {
        button: Button,
        cell: (usize, usize),
    },
}

fn button_of(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Navigate(_) => None,
    }
}

impl TerminalTab {
    /// The cell under a point. Rows can be above and below the view.
    fn cell_at(&self, position: Point<Pixels>) -> Option<At> {
        let cell = self.painter.cell()?;
        let across = (position.x - self.origin.x) / cell.width;
        let row = ((position.y - self.origin.y) / cell.height).floor() as isize;
        let last = self.screen.columns().checked_sub(1)?;
        let place = (across.max(0.) as usize).min(last);
        let column = self.painter.cell_at(row.max(0) as usize, place).min(last);
        let right_half = across - place as f32 >= 0.5;
        Some(At {
            row,
            column,
            // Right-to-left text begins at the right.
            right_half: right_half != (column != place),
        })
    }

    /// The same, for what has to be in view: links and programs.
    fn visible_cell(&self, position: Point<Pixels>) -> Option<(usize, usize)> {
        let at = self.cell_at(position)?;
        let last = self.screen.rows().len().checked_sub(1)?;
        Some((at.row.clamp(0, last as isize) as usize, at.column))
    }

    /// Whether the program gets the mouse. With Shift the person has it.
    fn is_reported(&self, modifiers: Modifiers) -> bool {
        !modifiers.shift
            && !self.has_ended()
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.modes().intersects(Modes::ANY_MOUSE))
    }

    fn report(&self, event: MouseEvent, modifiers: Modifiers, (row, column): (usize, usize)) {
        if let Some(session) = &self.session
            && let Some(bytes) = mouse::encode(event, mods(modifiers), row, column, session.modes())
        {
            session.report(bytes);
        }
    }

    pub(crate) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let (Some(session), Some(at), Some(button)) = (
            self.session.clone(),
            self.cell_at(event.position),
            button_of(event.button),
        ) else {
            return;
        };
        if event.position.x > self.pane.right() - metrics::SCROLLBAR_LANE {
            return;
        }
        let modifiers = event.modifiers;
        if self.is_reported(modifiers) {
            if let Some(cell) = self.visible_cell(event.position) {
                self.report(MouseEvent::Press(button), modifiers, cell);
                self.mouse.held = Held::Reported { button, cell };
            }
            return;
        }
        match button {
            Button::Left if modifiers.control => {
                if let Some(link) = self.link_at(event.position) {
                    self.open_link(link.target, window, cx);
                }
            }
            Button::Left => {
                if modifiers.shift && self.screen.has_selection() {
                    session.extend_selection(at);
                } else {
                    let what = match event.click_count % 3 {
                        _ if modifiers.alt => Select::Block,
                        2 => Select::Words,
                        0 => Select::Lines,
                        _ => Select::Text,
                    };
                    session.select(what, at);
                }
                self.mouse.held = Held::Selecting {
                    pointer: event.position,
                    scrolling: None,
                };
                cx.notify();
            }
            Button::Right if modifiers.shift => self.show_menu(event.position, false, window, cx),
            // As in Windows Terminal: with a selection it copies, without one it pastes.
            Button::Right if self.screen.has_selection() => self.copy(cx),
            Button::Right => self.paste(window, cx),
            Button::Middle => {}
        }
    }

    pub(crate) fn mouse_moved(
        &mut self,
        event: &MouseMoveEvent,
        over: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.mouse.held {
            // The button was let go where nobody could tell.
            Held::Selecting { .. } | Held::Reported { .. } if event.pressed_button.is_none() => {
                self.mouse.held = Held::Nothing;
            }
            Held::Selecting { .. } => return self.drag(event.position, window, cx),
            Held::Reported { button, cell } => {
                if let Some(now) = self.visible_cell(event.position).filter(|now| *now != cell) {
                    self.report(MouseEvent::Move(Some(button)), event.modifiers, now);
                    self.mouse.held = Held::Reported { button, cell: now };
                }
                return;
            }
            Held::Nothing => {}
        }
        if over && self.is_reported(event.modifiers) {
            if let Some(cell) = self.visible_cell(event.position) {
                self.report(MouseEvent::Move(None), event.modifiers, cell);
            }
            return;
        }
        self.point_at(event.position, over && event.modifiers.control, cx);
    }

    pub(crate) fn mouse_up(&mut self, event: &MouseUpEvent) {
        match std::mem::take(&mut self.mouse.held) {
            Held::Reported { button, cell } if button_of(event.button) == Some(button) => {
                let cell = self.visible_cell(event.position).unwrap_or(cell);
                self.report(MouseEvent::Release(button), event.modifiers, cell);
            }
            Held::Selecting { .. } if event.button == MouseButton::Left => {}
            other => self.mouse.held = other,
        }
    }

    /// Moves the end of the selection to the pointer, and scrolls while it is above or below the text.
    fn drag(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(at)) = (&self.session, self.cell_at(position)) else {
            return;
        };
        session.extend_selection(at);
        cx.notify();
        let outside = at.row < 0 || at.row >= self.screen.rows().len() as isize;
        let Held::Selecting { pointer, scrolling } = &mut self.mouse.held else {
            return;
        };
        *pointer = position;
        if !outside {
            *scrolling = None;
        } else if scrolling.is_none() {
            *scrolling = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(DRAG_SCROLL).await;
                    if this.update(cx, Self::scroll_in_drag).is_err() {
                        return;
                    }
                }
            }));
        }
    }

    fn scroll_in_drag(&mut self, cx: &mut Context<Self>) {
        let Held::Selecting { pointer, .. } = self.mouse.held else {
            return;
        };
        let (Some(session), Some(at)) = (&self.session, self.cell_at(pointer)) else {
            return;
        };
        let rows = self.screen.rows().len() as isize;
        // The further away, the faster.
        if at.row < 0 {
            session.scroll(Scroll::Up(at.row.unsigned_abs()));
        } else if at.row >= rows {
            session.scroll(Scroll::Down((at.row - rows + 1).unsigned_abs()));
        }
        session.extend_selection(at);
        cx.notify();
    }

    pub(crate) fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(cell)) = (self.session.clone(), self.painter.cell()) else {
            return;
        };
        let lines = event.delta.pixel_delta(cell.height, self.pane.size).y / cell.height;
        if lines == 0. {
            return;
        }
        cx.stop_propagation();
        let reported = self.is_reported(event.modifiers);
        // A program hears of notches, and decides itself how far each one goes.
        let step = match event.delta {
            _ if !reported => 1.,
            ScrollDelta::Lines(_) => lines.abs().min(LINES_OF_A_NOTCH),
            _ => LINES_OF_A_NOTCH,
        };
        if self.mouse.wheel * lines < 0. {
            self.mouse.wheel = 0.;
        }
        self.mouse.wheel += lines / step;
        let count = self.mouse.wheel.trunc();
        self.mouse.wheel -= count;
        let (up, count) = (count > 0., count.abs() as usize);
        if count == 0 {
            return;
        }
        if reported {
            let Some(cell) = self.visible_cell(event.position) else {
                return;
            };
            for _ in 0..count {
                let wheel = if up {
                    MouseEvent::WheelUp
                } else {
                    MouseEvent::WheelDown
                };
                self.report(wheel, event.modifiers, cell);
            }
            return;
        }
        let modes = session.modes();
        if modes.contains(Modes::FULL_SCREEN) {
            // `less` and `more` in WSL have no history of ours to scroll. They understand arrow keys.
            if modes.contains(Modes::WHEEL_SENDS_ARROWS)
                && let Some(key) =
                    keys::encode(if up { "up" } else { "down" }, Mods::default(), modes)
            {
                session.report(key.repeat(count));
            }
            return;
        }
        session.scroll(if up {
            Scroll::Up(count)
        } else {
            Scroll::Down(count)
        });
        cx.notify();
    }

    // --- links -----------------------------------------------------------------------------------------------------

    fn link_at(&self, position: Point<Pixels>) -> Option<Link> {
        let at = self.cell_at(position)?;
        let row = usize::try_from(at.row).ok()?;
        // The empty space after the last column is not a part of it.
        let cell = self.painter.cell()?;
        let end = self.origin.x + cell.width * self.screen.columns() as f32;
        if row >= self.screen.rows().len() || position.x < self.origin.x || position.x > end {
            return None;
        }
        self.session.as_ref()?.link_at(row, at.column)
    }

    /// Underlines the link under the pointer, or none.
    fn point_at(&mut self, position: Point<Pixels>, wanted: bool, cx: &mut Context<Self>) {
        let link = wanted.then(|| self.link_at(position)).flatten();
        if link != self.mouse.link {
            self.mouse.link = link;
            cx.notify();
        }
    }

    pub(crate) fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pointer = window.mouse_position();
        let over = self.pane.contains(&pointer) && !self.is_reported(event.modifiers);
        self.point_at(pointer, over && event.modifiers.control, cx);
    }

    fn open_link(&mut self, target: LinkTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.mouse.link = None;
        cx.notify();
        let guesses = match target {
            LinkTarget::Web(address) => return cx.open_url(&address),
            LinkTarget::Path(guesses) => guesses,
        };
        let folder = self.folder();
        let (answer, answered) = oneshot::channel();
        // It may be on a server that is off.
        Worker::new("bex-link").post(move || {
            answer.send(find(&guesses, folder.as_ref())).ok();
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some((folder, name))) = answered.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.open_location(Location::Local(folder), name, window, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// The first of the paths that exists: its folder, and its name if it is a file.
fn find(guesses: &[PathGuess], folder: Option<&LocalPath>) -> Option<(LocalPath, Option<Name>)> {
    guesses.iter().find_map(|guess| {
        let path = match folder {
            Some(folder) => folder.resolve(&guess.path)?,
            None => LocalPath::parse(&guess.path)?,
        };
        let found = std::fs::metadata(path.to_path_buf()).ok()?;
        if found.is_dir() {
            return Some((path, None));
        }
        let name = path.file_name()?.to_name();
        Some((path.parent()?, Some(name)))
    })
}
