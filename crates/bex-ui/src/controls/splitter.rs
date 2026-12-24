use std::{cell::Cell, rc::Rc};

use gpui::{
    App, CursorStyle, DispatchPhase, FocusHandle, HitboxBehavior, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Orientation, ParentElement as _, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, prelude::FluentBuilder as _,
    px,
};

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
/// Dragging follows the pointer without a delay, arrow keys move by 8 px when it has the focus, and a double
/// click puts the default width back.
#[derive(IntoElement)]
pub struct Splitter {
    id: SharedString,
    name: SharedString,
    width: Pixels,
    min: Pixels,
    max: Pixels,
    pane_after: bool,
    focus_handle: Option<FocusHandle>,
    on_resize: Option<ResizeHandler>,
    on_reset: Option<ResetHandler>,
    on_finish: Option<ResetHandler>,
}

/// Where the pointer and the edge were when the drag began.
#[derive(Clone, Copy)]
struct Drag {
    pointer: Pixels,
    width: Pixels,
    /// The edge has followed the pointer. A press alone changes nothing.
    moved: bool,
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
            pane_after: false,
            focus_handle: None,
            on_resize: None,
            on_reset: None,
            on_finish: None,
        }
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
}

impl RenderOnce for Splitter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let drag = window
            .use_keyed_state(
                SharedString::from(format!("{}.drag", self.id)),
                cx,
                |_, _| Rc::new(Cell::new(None::<Drag>)),
            )
            .read(cx)
            .clone();
        let direction = if self.pane_after { -1. } else { 1. };
        let (width, min, max) = (self.width, self.min, self.max);
        let focused = self
            .focus_handle
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window) && window.last_input_was_keyboard());

        let (keyboard, keyboard_finish) = (self.on_resize.clone(), self.on_finish.clone());
        let on_key_down = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let target = match event.keystroke.key.as_str() {
                "left" => width - KEYBOARD_STEP * direction,
                "right" => width + KEYBOARD_STEP * direction,
                "home" => min,
                "end" => max,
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
        let pointer = canvas(
            {
                let drag = drag.clone();
                move |bounds, window, _| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouse);
                    if drag.get().is_some() {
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
                            drag.set(None);
                            if let Some(on_reset) = &on_reset {
                                on_reset(window, cx);
                            }
                        } else {
                            drag.set(Some(Drag {
                                pointer: event.position.x,
                                width,
                                moved: false,
                            }));
                            window.capture_pointer(hitbox.id);
                        }
                    }
                });
                window.on_mouse_event({
                    let drag = drag.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        let Some(start) = drag.get().filter(|_| phase == DispatchPhase::Capture)
                        else {
                            return;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            // The button came up outside the window.
                            drag.set(None);
                            return;
                        }
                        let moved = (event.position.x - start.pointer) * direction;
                        if moved == px(0.) && !start.moved {
                            return;
                        }
                        drag.set(Some(Drag {
                            moved: true,
                            ..start
                        }));
                        if let Some(on_resize) = &on_resize {
                            on_resize((start.width + moved).clamp(min, max), window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && let Some(done) = drag.take()
                    {
                        if let Some(on_finish) = on_finish.as_ref().filter(|_| done.moved) {
                            on_finish(window, cx);
                        }
                        cx.stop_propagation();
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
