//! What moves while Bex waits for something of unknown length.

use std::time::Duration;

use gpui::{
    App, ElementId, Hsla, IntoElement, Styled as _, Task, TimedTransformation, Window, svg,
};

/// Work that ends sooner shows nothing, so that fast folders do not flicker.
const WAIT: Duration = Duration::from_millis(300);
/// Smooth, and half the work on a screen that could show 120.
const FRAMES_PER_SECOND: f32 = 60.;

/// Whether the element with this id has been there for 300 ms. The view around it is drawn again once, when they are over.
pub(super) fn waited(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> bool {
    struct Wait {
        over: bool,
        _timer: Task<()>,
    }
    window
        .use_keyed_state(id, cx, |_, cx| Wait {
            over: false,
            _timer: cx.spawn(async move |wait, cx| {
                cx.background_executor().timer(WAIT).await;
                wait.update(cx, |wait: &mut Wait, cx| {
                    wait.over = true;
                    cx.notify();
                })
                .ok();
            }),
        })
        .read(cx)
        .over
}

/// A picture that moves on and on, in one `color`. It is as large as its parent.
///
/// This is not `with_animation`, which draws the view around it for every frame: the list of a folder that loads, or the
/// whole window. Here GPUI only moves the finished picture on the graphics card. It stops by itself when the picture is
/// scrolled out of its pane.
pub(super) fn moving(
    picture: &str,
    color: Hsla,
    motion: TimedTransformation,
) -> impl IntoElement + use<> {
    svg()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .data(picture.as_bytes())
        // An svg has no colour from its parent, and without one GPUI paints nothing.
        .text_color(color)
        .with_timed_transformation(motion.with_max_fps(FRAMES_PER_SECOND))
}

#[cfg(test)]
mod tests {
    use gpui::{
        AnyElement, Context, ParentElement as _, Render, TestAppContext,
        TestBackgroundExecutorExt as _, VisualTestContext, div,
    };

    use super::*;
    use crate::{ProgressBar, ProgressRing, Theme, ThemeChoice};

    struct Busy {
        drawn: usize,
        what: fn() -> AnyElement,
    }

    impl Render for Busy {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn += 1;
            div().size_full().child((self.what)())
        }
    }

    /// Lets 20 frames go by in `time`. Returns how often the view was drawn until now, and whether something still moves.
    fn frames(cx: &mut VisualTestContext, time: Duration) -> (usize, bool) {
        for _ in 0..20 {
            cx.executor().advance_clock(time / 20);
            cx.run_until_parked();
            cx.platform_window().simulate_scheduled_frame();
            cx.run_until_parked();
        }
        let drawn = cx.update(|window, cx| {
            let view = window.root::<Busy>().flatten().expect("the view");
            view.read(cx).drawn
        });
        // GPUI asks the screen for another frame only as long as a picture that moves was really painted.
        (drawn, cx.platform_window().frame_scheduled())
    }

    #[gpui::test]
    fn what_moves_is_painted_and_draws_no_view_again(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let waiting: [fn() -> AnyElement; 2] = [
            || ProgressRing::waiting("ring", "Example").into_any_element(),
            || ProgressBar::waiting("bar", "Example").into_any_element(),
        ];
        for (index, what) in waiting.into_iter().enumerate() {
            let window = cx.add_window(|_, _| Busy { drawn: 0, what });
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            let (before, moves) = frames(&mut cx, WAIT - Duration::from_millis(20));
            assert!(!moves, "{index}: nothing shows at first");
            let (shown, moves) = frames(&mut cx, Duration::from_millis(100));
            assert!(
                (before + 1..=before + 2).contains(&shown),
                "{index}: {before} {shown}"
            );
            assert!(moves, "{index} shows and moves");
            assert_eq!(
                frames(&mut cx, Duration::from_secs(10)),
                (shown, true),
                "{index}"
            );
        }
    }
}
