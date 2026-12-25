//! Opening windows.

use bex_platform::Owner;
use bex_ui::{ActiveTheme as _, metrics};
use gpui::{
    App, AppContext as _, Bounds, Global, Pixels, Point, Task, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};

use crate::{TabRequest, session, workbench::Workbench};

/// How far a window is from the one that it is opened beside, to the right and down.
const STEP: Pixels = px(26.);

/// A window that should exist: its tabs and its place on the screen. [`Workbench::session`] makes one from a window.
#[derive(Clone, Debug, Default)]
pub struct WindowRequest {
    /// The tabs from first to last. Empty opens what a new tab shows.
    pub tabs: Vec<TabRequest>,
    /// Which of them is in front.
    pub active: usize,
    /// Where it goes. `None` puts it in the middle of the main screen, or beside the window that is there already.
    ///
    /// The caller has to make sure that the place still exists: a monitor can be gone.
    pub bounds: Option<WindowBounds>,
}

/// Opens a window. Its tabs are created at once, but only the one in front starts to load.
///
/// The task gives the handle once the window exists. Detach it when you do not need the handle.
pub fn open_window(
    request: WindowRequest,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<Workbench>>> {
    open(request, true, cx)
}

/// `focus` gives it the keyboard.
pub(crate) fn open(
    request: WindowRequest,
    focus: bool,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<Workbench>>> {
    let bounds = request.bounds.unwrap_or_else(|| {
        let middle = Bounds::centered(None, size(px(1180.), px(760.)), cx);
        WindowBounds::Windowed(free_place(middle, &places(cx), screen_of(middle, cx)))
    });
    let options = WindowOptions {
        display_id: session::display_for(&bounds, cx),
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some("Bex".into()),
            // Bex draws the title bar; Windows still moves, sizes and snaps the window.
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus,
        window_background: background(mica(cx)),
        window_min_size: Some(size(metrics::WINDOW_MIN_WIDTH, metrics::WINDOW_MIN_HEIGHT)),
        ..WindowOptions::default()
    };
    bex_settings::perf::mark("asking for the window");
    cx.open_window(options, move |window, cx| {
        bex_settings::perf::mark("gpui: window made");
        let workbench = cx.new(|cx| Workbench::new(window, cx));
        Workbench::fill(&workbench, &request, window, cx);
        bex_settings::perf::mark("tabs made");
        workbench
    })
}

/// Another program took the Mica away from one of the windows. It does so with every window, and the person would see
/// through each new one until Bex notices. So all of them are painted from then on, until Bex is closed: asking again
/// would only start a quarrel with that program.
struct MicaTaken;
impl Global for MicaTaken {}

/// Whether windows are on Mica: Windows draws it, the person wants it and nobody has taken it away.
pub(crate) fn mica(cx: &App) -> bool {
    cx.theme().mica() && !cx.has_global::<MicaTaken>()
}

pub(crate) fn mica_was_taken(cx: &mut App) {
    cx.set_global(MicaTaken);
    cx.refresh_windows();
}

/// What Windows draws behind the window. Without Mica that is nothing at all, and asking for it all the same leaves a
/// window that the person sees through.
pub(crate) fn background(mica: bool) -> WindowBackgroundAppearance {
    if mica {
        WindowBackgroundAppearance::MicaAltBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// The handle of the window, for Windows.
pub(crate) fn owner(window: &Window) -> Owner {
    // Not for the whole file: `Window` has a method of its own with the same name.
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Owner(handle.hwnd.get()),
        _ => Owner::NONE,
    }
}

/// Where a window goes that is opened beside this one: a step further, as Windows places a second one, so that both can
/// be seen. Beside one that fills the screen it is `None`, the middle of the main screen.
pub(crate) fn beside(front: WindowBounds, cx: &mut App) -> Option<WindowBounds> {
    let WindowBounds::Windowed(front) = front else {
        return None;
    };
    let mut taken = places(cx);
    // It is not among them while it is being updated itself.
    taken.push(front.origin);
    let place = free_place(front, &taken, screen_of(front, cx));
    Some(WindowBounds::Windowed(place))
}

/// Where the open windows are.
fn places(cx: &mut App) -> Vec<Point<Pixels>> {
    let windows = cx.windows();
    let place = |window: gpui::AnyWindowHandle| {
        let bounds = window.update(cx, |_, window, _| window.window_bounds().get_bounds());
        bounds.ok().map(|bounds| bounds.origin)
    };
    windows.into_iter().filter_map(place).collect()
}

/// The part of the screen, without the taskbar, that a window at this place would be on.
fn screen_of(window: Bounds<Pixels>, cx: &App) -> Bounds<Pixels> {
    session::display_for(&WindowBounds::Windowed(window), cx)
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display())
        .map_or(window, |screen| screen.visible_bounds())
}

/// The first place that no other window starts at, step by step from `start`. A step that would leave the screen starts
/// again at its edge. The window is made smaller if the screen is.
fn free_place(
    start: Bounds<Pixels>,
    taken: &[Point<Pixels>],
    screen: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let size = start.size.min(&screen.size);
    let last = screen.bottom_right() - point(size.width, size.height);
    let inside = |at: Point<Pixels>| {
        let along = |at: Pixels, first: Pixels, last: Pixels| {
            if at >= first && at <= last { at } else { first }
        };
        point(
            along(at.x, screen.left(), last.x),
            along(at.y, screen.top(), last.y),
        )
    };
    let is_taken = |at: Point<Pixels>| {
        let near = |a: Pixels, b: Pixels| (a - b).abs() < STEP / 2.;
        (taken.iter()).any(|other| near(at.x, other.x) && near(at.y, other.y))
    };
    let mut at = inside(start.origin);
    // More windows than places: then two have to share one.
    for _ in taken {
        if !is_taken(at) {
            break;
        }
        at = inside(at + point(STEP, STEP));
    }
    Bounds::new(at, size)
}

/// Opens a window from a menu or a key, where nobody waits for it.
pub(crate) fn open_and_forget(request: WindowRequest, cx: &mut App) {
    let opening = open_window(request, cx);
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            log::error!("could not open a window: {error:#}");
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn every_new_window_can_be_seen() {
        // A laptop with a taskbar, and a second screen on the left.
        for screen in [
            bounds(0., 0., 1440., 852.),
            bounds(-1920., 100., 1920., 1032.),
        ] {
            let first = Bounds::centered_at(screen.center(), size(px(1180.), px(760.)));
            let mut windows = vec![first];
            for _ in 0..20 {
                let taken: Vec<_> = windows.iter().map(|window| window.origin).collect();
                let last = *windows.last().expect("there is one");
                let next = free_place(last, &taken, screen);
                assert_eq!(next.size, first.size);
                assert_eq!(next.intersect(&screen), next, "it is on the screen");
                for other in &windows {
                    let away = next.origin - other.origin;
                    assert!(away.x.abs() >= STEP / 2. || away.y.abs() >= STEP / 2.);
                }
                windows.push(next);
            }
            assert_eq!(windows[1].origin, first.origin + point(STEP, STEP));
        }
    }

    #[test]
    fn a_window_is_no_larger_than_the_screen() {
        // Full HD at 150%.
        let screen = bounds(0., 0., 1280., 672.);
        let middle = Bounds::centered_at(screen.center(), size(px(1180.), px(760.)));
        let first = free_place(middle, &[], screen);
        assert_eq!(first, bounds(50., 0., 1180., 672.));
        let second = free_place(first, &[first.origin], screen);
        assert_eq!(second, bounds(76., 0., 1180., 672.));
        // It fills the screen, so there is no other place.
        let all = free_place(screen, &[screen.origin], screen);
        assert_eq!(all, screen);
    }
}
