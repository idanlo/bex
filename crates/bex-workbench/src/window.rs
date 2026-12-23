//! Opening windows.

use bex_ui::metrics;
use gpui::{
    App, AppContext as _, Bounds, Task, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};

use crate::{
    TabRequest,
    workbench::{Workbench, default_tab},
};

/// A window that should exist: its tabs and its place on the screen. [`Workbench::session`] makes one from a window.
#[derive(Clone, Debug, Default)]
pub struct WindowRequest {
    /// The tabs from first to last. Empty opens what a new tab shows.
    pub tabs: Vec<TabRequest>,
    /// Which of them is in front.
    pub active: usize,
    /// Where it goes. `None` puts it in the middle of the main screen.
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
    let bounds = request.bounds.unwrap_or_else(|| {
        WindowBounds::Windowed(Bounds::centered(None, size(px(1180.), px(760.)), cx))
    });
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some("Bex".into()),
            // Bex draws the title bar; Windows still moves, sizes and snaps the window.
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_background: WindowBackgroundAppearance::MicaAltBackdrop,
        window_min_size: Some(size(metrics::WINDOW_MIN_WIDTH, metrics::WINDOW_MIN_HEIGHT)),
        ..WindowOptions::default()
    };
    cx.open_window(options, move |window, cx| {
        let workbench = cx.new(|cx| Workbench::new(window, cx));
        workbench.update(cx, |workbench, cx| {
            let mut tabs = request.tabs;
            if tabs.is_empty() {
                tabs.extend(default_tab(cx));
            }
            workbench.restore_tabs(tabs, request.active, window, cx);
        });
        workbench
    })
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
