use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use gpui::{
    App, CursorStyle, DispatchPhase, FocusHandle, HitboxBehavior, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Orientation, ParentElement as _, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};

use super::on_escape;
use crate::{ActiveTheme as _, ControlExt as _, metrics};

/// One press of an arrow key moves the edge by this much.
const KEYBOARD_STEP: Pixels = px(8.);

type ResizeHandler = Rc<dyn Fn(Pixels, &mut Window, &mut App)>;
type ResetHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The edge between two panes, as something to drag.
///
/// It draws nothing until the keyboard focuses it: the pointer's shape says that the edge moves. The element is
/// [`metrics::RESIZE_ZONE`] wide and as high as its parent; put it in an absolutely positioned box centred on
/// the edge. The owner keeps the width: the splitter only reports the new one.
///
/// Dragging follows the pointer without a delay, and Esc puts the edge back to where it was. Arrow keys move by 8 px when
/// it has the focus, Home and End go to the smallest and the largest width, and a double click puts the default width back.
#[derive(IntoElement)]
pub struct Splitter {
    id: SharedString,
    name: SharedString,
    width: Pixels,
    min: Pixels,
    max: Pixels,
    end: Pixels,
    pane_after: bool,
    focus_handle: Option<FocusHandle>,
    on_resize: Option<ResizeHandler>,
    on_reset: Option<ResetHandler>,
    on_finish: Option<ResetHandler>,
    on_cancel: Option<ResetHandler>,
}

/// Where the pointer and the edge were when the drag began.
struct Drag {
    pointer: Pixels,
    width: Pixels,
    /// The edge has followed the pointer, and Esc puts it back. A press alone changes nothing.
    moved: Option<Subscription>,
}

type State = RefCell<Option<Drag>>;

/// Esc ends the drag although the button is still down.
fn cancel(drag: &Weak<State>, window: &mut Window, back: impl FnOnce(Pixels, &mut Window)) {
    let start = drag.upgrade().and_then(|drag| drag.borrow_mut().take());
    if let Some(start) = start {
        window.release_pointer();
        back(start.width, window);
    }
}

impl Splitter {
    /// A splitter for a pane that is `width` wide now. `name` says which pane: "Resize navigation pane".
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        width: Pixels,
        min: Pixels,
        max: Pixels,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            width,
            min,
            max: max.max(min),
            end: max.max(min),
            pane_after: false,
            focus_handle: None,
            on_resize: None,
            on_reset: None,
            on_finish: None,
            on_cancel: None,
        }
    }

    /// Where the End key goes, when that is less than the largest width.
    pub(super) fn end(mut self, end: Pixels) -> Self {
        self.end = end;
        self
    }

    /// The pane is on the right of the splitter, so moving left makes it wider.
    pub fn pane_after(mut self) -> Self {
        self.pane_after = true;
        self
    }

    /// Lets the keyboard reach the splitter through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Called with the new width, already within the limits.
    pub fn on_resize(mut self, handler: impl Fn(Pixels, &mut Window, &mut App) + 'static) -> Self {
        self.on_resize = Some(Rc::new(handler));
        self
    }

    /// Called on a double click. The owner sets its default width.
    pub fn on_reset(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_reset = Some(Rc::new(handler));
        self
    }

    /// Called when the width has its final value: the button came up after a drag, or an arrow key was used. The time
    /// to save it.
    pub fn on_finish(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_finish = Some(Rc::new(handler));
        self
    }

    /// Called when Esc ends a drag, for an owner that has more to put back than the width. Without it `on_resize` gets the
    /// width from before.
    pub(super) fn on_cancel(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Splitter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let drag = window
            .use_keyed_state(
                SharedString::from(format!("{}.drag", self.id)),
                cx,
                |_, _| Rc::new(State::default()),
            )
            .read(cx)
            .clone();
        let direction = if self.pane_after { -1. } else { 1. };
        let (width, min, max) = (self.width, self.min, self.max);
        let end = self.end.clamp(min, max);
        let focused = self
            .focus_handle
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window) && window.last_input_was_keyboard());

        let (keyboard, keyboard_finish) = (self.on_resize.clone(), self.on_finish.clone());
        let on_key_down = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            // Alt+Left is Back.
            if event.keystroke.modifiers.modified() {
                return;
            }
            let target = match event.keystroke.key.as_str() {
                "left" => width - KEYBOARD_STEP * direction,
                "right" => width + KEYBOARD_STEP * direction,
                "home" => min,
                "end" => end,
                _ => return,
            };
            if let Some(on_resize) = &keyboard {
                on_resize(target.clamp(min, max), window, cx);
            }
            if let Some(on_finish) = &keyboard_finish {
                on_finish(window, cx);
            }
            cx.stop_propagation();
        };

        let (on_resize, on_reset, on_finish) = (self.on_resize, self.on_reset, self.on_finish);
        let back = {
            let (on_resize, on_cancel) = (on_resize.clone(), self.on_cancel);
            move |width: Pixels, window: &mut Window, cx: &mut App| match (&on_cancel, &on_resize) {
                (Some(on_cancel), _) => on_cancel(window, cx),
                (None, Some(on_resize)) => on_resize(width, window, cx),
                (None, None) => {}
            }
        };
        let pointer = canvas(
            {
                let drag = drag.clone();
                move |bounds, window, _| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouse);
                    if drag.borrow().is_some() {
                        // Hitboxes are new in every frame. Keeping the capture means that nothing else lights
                        // up when the pointer runs ahead of the edge.
                        window.capture_pointer(hitbox.id);
                    }
                    hitbox
                }
            },
            move |_, hitbox, window, _| {
                window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
                window.on_mouse_event({
                    let (drag, on_reset) = (drag.clone(), on_reset.clone());
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        if event.click_count == 2 {
                            drag.take();
                            if let Some(on_reset) = &on_reset {
                                on_reset(window, cx);
                            }
                        } else {
                            drag.replace(Some(Drag {
                                pointer: event.position.x,
                                width,
                                moved: None,
                            }));
                            window.capture_pointer(hitbox.id);
                        }
                    }
                });
                let finish = {
                    let drag = drag.clone();
                    move |window: &mut Window, cx: &mut App| {
                        let Some(done) = drag.take() else {
                            return;
                        };
                        if let Some(on_finish) = on_finish.as_ref().filter(|_| done.moved.is_some())
                        {
                            on_finish(window, cx);
                        }
                        cx.stop_propagation();
                    }
                };
                window.on_mouse_event({
                    let finish = finish.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let mut state = drag.borrow_mut();
                        let Some(start) = state.as_mut() else {
                            return;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            // The button came up outside the window.
                            drop(state);
                            finish(window, cx);
                            return;
                        }
                        let moved = (event.position.x - start.pointer) * direction;
                        if moved == px(0.) && start.moved.is_none() {
                            return;
                        }
                        let to = (start.width + moved).clamp(min, max);
                        start.moved.get_or_insert_with(|| {
                            let (drag, back) = (Rc::downgrade(&drag), back.clone());
                            on_escape(window, cx, move |window, cx| {
                                cancel(&drag, window, |width, window| back(width, window, cx));
                            })
                        });
                        drop(state);
                        if let Some(on_resize) = &on_resize {
                            on_resize(to, window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        finish(window, cx);
                    }
                });
            },
        )
        .size_full();

        div()
            .control(self.id, Role::Splitter, self.name)
            .aria_orientation(Orientation::Vertical)
            .aria_numeric_value(f64::from(f32::from(width)))
            .aria_min_numeric_value(f64::from(f32::from(min)))
            .aria_max_numeric_value(f64::from(f32::from(max)))
            .relative()
            .h_full()
            .w(metrics::RESIZE_ZONE)
            .when_some(self.focus_handle, |zone, handle| {
                zone.track_focus(&handle).on_key_down(on_key_down)
            })
            .child(pointer)
            .when(focused, |zone| {
                zone.child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .left((metrics::RESIZE_ZONE - metrics::STROKE_WIDTH_THICK) / 2.)
                        .w(metrics::STROKE_WIDTH_THICK)
                        .bg(theme.colors.focus_stroke_color_outer),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, VisualTestContext, point, size};

    use super::*;
    use crate::{
        Theme, ThemeChoice,
        controls::{at_once, press_and_move},
    };

    struct Pane {
        width: Pixels,
        finished: usize,
    }

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let splitter = Splitter::new("splitter", "Resize pane", self.width, px(100.), px(300.))
                .on_resize(cx.processor(|pane: &mut Pane, width, _, cx| {
                    pane.width = width;
                    cx.notify();
                }))
                .on_finish({
                    let pane = cx.weak_entity();
                    move |_, cx| {
                        let _ = pane.update(cx, |pane, _| pane.finished += 1);
                    }
                });
            div().size_full().child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(self.width)
                    .child(splitter),
            )
        }
    }

    #[gpui::test]
    fn esc_puts_the_edge_back(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|_, _| Pane {
            width: px(200.),
            finished: 0,
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        let state = |cx: &mut VisualTestContext| {
            window
                .read_with(cx, |pane, _| (pane.width, pane.finished))
                .expect("the window is open")
        };
        let at = |x: f32| point(px(x), px(50.));

        at_once(press_and_move(&[at(202.), at(252.)], false), &mut cx);
        assert_eq!(state(&mut cx), (px(250.), 0));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(&mut cx), (px(200.), 0));
        // The button is still down, and the edge stays where it was put.
        let none = gpui::Modifiers::none();
        cx.simulate_mouse_move(at(280.), MouseButton::Left, none);
        cx.simulate_mouse_up(at(280.), MouseButton::Left, none);
        assert_eq!(state(&mut cx), (px(200.), 0));

        // Without Esc it is saved, once, however fast it was.
        at_once(press_and_move(&[at(202.), at(222.)], true), &mut cx);
        assert_eq!(state(&mut cx), (px(220.), 1));
        // A press alone changes nothing.
        cx.run_until_parked();
        at_once(press_and_move(&[at(222.)], true), &mut cx);
        assert_eq!(state(&mut cx), (px(220.), 1));
    }
}
