//! What moves while Bex waits for something of unknown length.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{App, Bounds, ElementId, IntoElement, Pixels, Styled as _, Task, Window, canvas};

/// Work that ends sooner shows nothing, so that fast folders do not flicker.
const WAIT: Duration = Duration::from_millis(300);

/// From one picture to the next. Each one draws the whole view around the element again, for as long as a slow server
/// takes: at the speed of the screen that kept a quarter of a core busy, and it looks no better.
const FRAME: Duration = Duration::from_millis(33);

struct Shown {
    since: Instant,
    /// The next picture and when it is due. The view is drawn for other reasons too, and those must not add more.
    next: Option<(Instant, Task<()>)>,
}

impl Shown {
    fn wake_at(&mut self, due: Instant, window: &Window, cx: &App) {
        let now = cx.background_executor().now();
        if self.next.as_ref().is_some_and(|(due, _)| *due > now) {
            return;
        }
        let view = window.current_view();
        let wake = window.spawn(cx, async move |cx| {
            // A timer can be a little early, and the picture would then ask for another one at once.
            loop {
                let left = due.saturating_duration_since(cx.background_executor().now());
                if left.is_zero() {
                    break;
                }
                cx.background_executor().timer(left).await;
            }
            cx.update(|_, cx| cx.notify(view)).ok();
        });
        self.next = Some((due, wake));
    }
}

/// An element that is painted again and again with the time since it appeared, after the first 300 ms.
///
/// It asks for the next picture only while a part of it is on the screen. GPUI's own animations go on when their element is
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
    let shown = window
        .use_keyed_state(id, cx, |_, _| {
            Rc::new(RefCell::new(Shown {
                since: now,
                next: None,
            }))
        })
        .read(cx)
        .clone();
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
            let now = cx.background_executor().now();
            let mut shown = shown.borrow_mut();
            let starts = shown.since + WAIT;
            if now >= starts {
                paint(bounds, Some(now - starts), window);
            }
            shown.wake_at(starts.max(now + FRAME), window, cx);
        },
    )
    .size_full()
}
