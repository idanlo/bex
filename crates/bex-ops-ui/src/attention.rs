//! Whether a key is meant for a question that came by itself.
//!
//! A question can open while somebody types, and a space or Enter in what they type would press its main button. That
//! replaces files, which can't be undone. So a key only answers when the person can have seen the question. Nothing here
//! runs by itself: the time is measured when a key arrives.

use std::{cell::Cell, ops::Range, rc::Rc, time::Duration, time::Instant};

use gpui::{
    App, Bounds, InputHandler, IntoElement, Keystroke, Pixels, Point, Styled as _, Subscription,
    UTF16Selection, Window, canvas,
};

use crate::model;

/// How long a question is on the screen before a key answers it: to look there, and to read its first line.
const TIME_TO_SEE: Duration = Duration::from_secs(1);
/// A key that came too early starts this pause again. So does one that is held down.
const PAUSE: Duration = Duration::from_millis(500);
/// The pause after text. Somebody who looks at the keys and types with two fingers takes this long for the next one.
const AFTER_TEXT: Duration = Duration::from_secs(3);

/// What is known about the person at the keyboard of one window.
#[derive(Clone, Copy, Debug, Default)]
struct State {
    /// Since when a question is on the screen that nobody asked for. `None` when there is none, or when the person has
    /// used it.
    unseen: Option<Instant>,
    /// The last key that came too early for it.
    early: Option<Instant>,
    /// The last key of a text that is being typed. A space is a part of it. Before there is a question, a command ends
    /// a text: letters that find a file are not typed blindly when Ctrl+V comes after them.
    text: Option<Instant>,
}

impl State {
    /// A key was pressed. Whether it has to be kept from the question.
    fn hold_back(&mut self, key: &Keystroke, now: Instant) -> bool {
        let held = &key.modifiers;
        let is_command = held.control || held.alt || held.platform;
        let Some(since) = self.unseen else {
            let is_text =
                key.key.chars().count() == 1 || matches!(&*key.key, "space" | "backspace");
            self.text = (is_text && !is_command).then_some(now);
            return false;
        };
        let has_passed = |at: Option<Instant>, time| {
            at.is_none_or(|at| now.saturating_duration_since(at) >= time)
        };
        let is_quiet = has_passed(Some(since), TIME_TO_SEE) && has_passed(self.early, PAUSE);
        // What the dialog has a use for. Everything else is meant for something behind it, and so is what comes next.
        let is_for_it = !is_command && matches!(&*key.key, "enter" | "space" | "tab" | "escape");
        // Esc decides nothing. Whoever notices the question while typing can put it away at once.
        let is_heard = is_quiet && (key.key == "escape" || has_passed(self.text, AFTER_TEXT));
        if is_for_it && is_heard {
            self.unseen = None;
            return false;
        }
        self.early = Some(now);
        if !is_for_it || key.key == "space" && self.text.is_some() {
            self.text = Some(now);
        }
        is_for_it || !is_quiet
    }

    /// Text came without a key, as remote-control programs and the touch keyboard send it. It is typing like any other.
    fn hear_text(&mut self, now: Instant) {
        if self.unseen.is_some() {
            (self.early, self.text) = (Some(now), Some(now));
        }
    }
}

/// The keyboard of one window.
pub(crate) struct Attention {
    state: Rc<Cell<State>>,
    _keys: Subscription,
}

impl Attention {
    pub fn new(window: &Window, cx: &mut App) -> Self {
        let here = window.window_handle().window_id();
        let state = Rc::<Cell<State>>::default();
        let keys = cx.intercept_keystrokes({
            let state = state.clone();
            move |event, window, cx| {
                if window.window_handle().window_id() != here {
                    return;
                }
                let mut now = state.get();
                if now.hold_back(&event.keystroke, model::now()) {
                    cx.stop_propagation();
                }
                state.set(now);
            }
        });
        Self { state, _keys: keys }
    }

    /// Hears the text that comes without a key. Draws nothing. Belongs into the window while a question is open, before
    /// what has fields: the last one who listens gets the text.
    pub fn listen(&self) -> impl IntoElement + use<> {
        let state = self.state.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                if let Some(focus) = window.focused(cx) {
                    window.handle_input(&focus, Listener(state), cx);
                }
            },
        )
        .absolute()
        .size_0()
    }

    /// A question opens that nobody asked for.
    pub fn wait_for_it(&self, window: &Window) {
        self.state.set(State {
            unseen: Some(model::now()),
            early: None,
            ..self.state.get()
        });
        // It is there from the moment it is on the screen, which can be late on a busy PC. The first of these runs just
        // before it is drawn, and the second after that.
        let state = self.state.clone();
        window.on_next_frame(|window, _| {
            window.on_next_frame(move |_, _| again(&state));
        });
    }

    /// The person comes back from another program, and sees the question only now.
    pub fn came_back(&self) {
        again(&self.state);
    }

    /// The person has used the question, or there is none any more.
    pub fn stop_waiting(&self) {
        self.state.set(State {
            unseen: None,
            ..self.state.get()
        });
    }
}

/// Notices that there was text, and keeps none of it.
struct Listener(Rc<Cell<State>>);

impl InputHandler for Listener {
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: &mut Window,
        _: &mut App,
    ) {
        let mut state = self.0.get();
        state.hear_text(model::now());
        self.0.set(state);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.replace_text_in_range(range, text, window, cx);
    }

    /// The buttons keep their keys, and no touch keyboard comes up for them.
    fn accepts_text_input(&mut self, _: &mut Window, _: &mut App) -> bool {
        false
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        None
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }
}

/// The time to see the question begins now, if it hasn't been seen yet.
fn again(state: &Cell<State>) {
    let now = state.get();
    state.set(State {
        unseen: now.unseen.map(|_| model::now()),
        ..now
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Types keys, each this many milliseconds after the one before. The question opens after `^`, and `text` is a
    /// character without a key. Returns the first key that gets through to it, if any of them would press a button.
    fn answered_by(keys: &[(&'static str, u64)]) -> Option<usize> {
        let mut now = Instant::now();
        let mut state = State::default();
        let asked = keys.iter().position(|(key, _)| *key == "^");
        for (index, (key, after)) in keys.iter().enumerate() {
            now += Duration::from_millis(*after);
            if *key == "^" {
                state.unseen = Some(now);
                continue;
            }
            if *key == "text" {
                state.hear_text(now);
                continue;
            }
            let key = Keystroke::parse(key).expect("a key");
            let is_kept = state.hold_back(&key, now);
            let is_asked = asked.is_some_and(|asked| index > asked);
            let presses = matches!(&*key.key, "enter" | "space");
            if is_asked && !is_kept && presses {
                return Some(index);
            }
        }
        None
    }

    #[test]
    fn what_is_typed_blindly_answers_nothing() {
        for pause in [20, 150, 400, 600, 900, 1200, 2000, 2900] {
            for first in ["ctrl-l", "c", "down", "f2", "alt-d", "backspace"] {
                let mut keys = vec![("ctrl-v", 0), ("^", 80), (first, pause)];
                for key in
                    "p r o g space f i l e s space a n d space space m o r e enter".split(' ')
                {
                    keys.push((key, pause));
                }
                assert_eq!(answered_by(&keys), None, "{first}, a key every {pause} ms");
            }
        }
    }

    #[test]
    fn a_text_that_was_begun_before_goes_on() {
        // The question comes in the middle of "new folder", and the space is the first key after it.
        let keys = [
            ("ctrl-v", 0),
            ("n", 900),
            ("e", 900),
            ("w", 900),
            ("^", 100),
        ];
        for pause in [100, 1100, 2000, 2800] {
            for next in ["space", "enter"] {
                let mut keys = keys.to_vec();
                keys.push((next, pause));
                assert_eq!(answered_by(&keys), None, "{next} after {pause} ms");
            }
        }
    }

    #[test]
    fn text_without_keys_is_typing_too() {
        for pause in [20, 300, 450, 900, 2000, 2900] {
            for next in ["space", "enter"] {
                let keys = [("ctrl-v", 0), ("^", 100), ("text", pause), ("text", pause)];
                let mut keys = [keys.as_slice(), &[(next, pause); 3]].concat();
                // A slow hand has read the question after the first of these keys, whatever it wanted to write.
                keys.truncate(if pause < 500 { 7 } else { 5 });
                assert_eq!(answered_by(&keys), None, "{next}, {pause} ms apart");
            }
        }
        // It can be read as well as after a key.
        let noticed = [("ctrl-v", 0), ("^", 80), ("text", 300), ("enter", 3000)];
        assert_eq!(answered_by(&noticed), Some(3));
        // What came before the question is not heard: nobody listens then.
        let before = [("text", 0), ("ctrl-v", 300), ("^", 80), ("enter", 1000)];
        assert_eq!(answered_by(&before), Some(3));
    }

    #[test]
    fn whoever_reads_it_is_answered_at_once() {
        for key in ["enter", "space"] {
            assert_eq!(
                answered_by(&[("ctrl-v", 0), ("^", 80), (key, 1000)]),
                Some(2)
            );
            // Letters found the folder, and then came a command.
            let found = [
                ("a", 0),
                ("enter", 300),
                ("ctrl-v", 300),
                ("^", 80),
                (key, 1000),
            ];
            assert_eq!(answered_by(&found), Some(4));
        }
        // Too early once, and again.
        let twice = [("ctrl-v", 0), ("^", 80), ("enter", 700), ("enter", 500)];
        assert_eq!(answered_by(&twice), Some(3));
        // Whoever uses Tab looks at the buttons.
        let tab = [("ctrl-v", 0), ("^", 80), ("tab", 1000), ("space", 50)];
        assert_eq!(answered_by(&tab), Some(3));
        // Somebody who typed, has noticed it and has read it.
        let noticed = [("ctrl-v", 0), ("^", 80), ("a", 300), ("enter", 3000)];
        assert_eq!(answered_by(&noticed), Some(3));
    }

    #[test]
    fn a_key_that_is_held_down_answers_nothing() {
        let mut keys = vec![("ctrl-v", 0), ("^", 80)];
        keys.extend([("enter", 33); 100]);
        assert_eq!(answered_by(&keys), None);
    }
}
