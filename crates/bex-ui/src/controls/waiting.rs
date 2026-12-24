//! What moves while Bex waits for something of unknown length.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{App, Bounds, ElementId, IntoElement, Pixels, Styled as _, Window, canvas};

/// Work that ends sooner shows nothing, so that fast folders do not flicker.
const WAIT: Duration = Duration::from_millis(300);

/// An element that is painted again and again with the time since it appeared, after the first 300 ms.
///
/// It asks for the next frame only while a part of it is on the screen. GPUI's own animations go on when their element is
/// scrolled out of its pane, and keep the window drawing for nobody.
///
/// With reduced motion `paint` gets `None` once: draw something still.
pub(super) fn waiting(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    paint: impl Fn(Bounds<Pixels>, Option<Duration>, &mut Window) + 'static,
) -> impl IntoElement {
    let now = cx.background_executor().now();
    let since = window
        .use_keyed_state(id, cx, |_, _| Rc::new(Cell::new(now)))
        .read(cx)
        .get();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            if !window.content_mask().bounds.intersects(&bounds) {
                return;
            }
            if cx.reduce_motion() {
                paint(bounds, None, window);
                return;
            }
            let time = cx.background_executor().now() - since;
            if time >= WAIT {
                paint(bounds, Some(time - WAIT), window);
            }
            window.request_animation_frame();
        },
    )
    .size_full()
}
