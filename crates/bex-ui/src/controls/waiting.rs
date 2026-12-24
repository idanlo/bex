//! What moves while Bex waits for something of unknown length.

use std::time::Duration;

use gpui::{App, ElementId, IntoElement, Styled as _, Task, TimedTransformation, Window, svg};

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

/// A picture that moves on and on, in one colour: the text colour of the result. It is as large as its parent.
///
/// This is not `with_animation`, which draws the view around it for every frame: the list of a folder that loads, or the
/// whole window. Here GPUI only moves the finished picture on the graphics card. It stops by itself when the picture is
/// scrolled out of its pane.
pub(super) fn moving(picture: &str, motion: TimedTransformation) -> impl IntoElement + use<> {
    svg()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .data(picture.as_bytes())
        .with_timed_transformation(motion.with_max_fps(FRAMES_PER_SECOND))
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, ParentElement as _, Render, TestAppContext, TestBackgroundExecutorExt as _,
        VisualTestContext, div,
    };

    use super::*;
    use crate::{ProgressBar, ProgressRing, Theme, ThemeChoice};

    struct Busy {
        drawn: usize,
    }

    impl Render for Busy {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn += 1;
            div()
                .size_full()
                .child(ProgressRing::waiting("ring", "Example"))
                .child(ProgressBar::waiting("bar", "Example"))
        }
    }

    #[gpui::test]
    fn what_moves_draws_no_view_again(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|_, _| Busy { drawn: 0 });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let frames = |cx: &mut VisualTestContext, time: Duration| {
            for _ in 0..20 {
                cx.executor().advance_clock(time / 20);
                cx.run_until_parked();
                cx.platform_window().simulate_scheduled_frame();
                cx.run_until_parked();
            }
            window
                .read_with(cx, |busy, _| busy.drawn)
                .expect("the window is open")
        };
        let before = frames(&mut cx, WAIT - Duration::from_millis(20));
        let shown = frames(&mut cx, Duration::from_millis(100));
        assert!(
            (before + 1..=before + 2).contains(&shown),
            "{before} {shown}"
        );
        assert_eq!(frames(&mut cx, Duration::from_secs(10)), shown);
    }
}
