//! The arrangement that all windows share, and the rules for narrow windows.

use bex_ui::metrics;
use gpui::{App, Global, Pixels, Window};

/// Where the tabs are and how wide the panes are. It is the same in every tab and window.
///
/// It comes from the settings and is saved when it changes ([`crate::AppSettings`]). Observe it with
/// `cx.observe_global::<ShellLayout>(..)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellLayout {
    /// Tabs run down the side instead of along the top.
    pub side_tabs: bool,
    /// The side tabs show only icons.
    pub tabs_collapsed: bool,
    /// Width of the side tabs when they are not collapsed.
    pub tabs_width: Pixels,
    /// Width of the navigation pane.
    pub nav_width: Pixels,
    /// The preview pane is switched on. A narrow window may still not show it.
    pub preview: bool,
    /// Width of the preview pane.
    pub preview_width: Pixels,
}

impl Default for ShellLayout {
    fn default() -> Self {
        Self {
            side_tabs: false,
            tabs_collapsed: false,
            tabs_width: metrics::TABSTRIP_WIDTH,
            nav_width: metrics::NAVPANE_WIDTH,
            // Until the settings are read. They open it (`Settings::preview_pane`).
            preview: false,
            preview_width: metrics::PREVIEW_WIDTH,
        }
    }
}

impl Global for ShellLayout {}

impl ShellLayout {
    /// The arrangement now.
    pub fn get(cx: &App) -> Self {
        *cx.global::<Self>()
    }

    /// Changes it in every window. Widths are kept within their limits.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let mut layout = Self::get(cx);
        change(&mut layout);
        layout.tabs_width = layout
            .tabs_width
            .clamp(metrics::TABSTRIP_MIN_WIDTH, metrics::TABSTRIP_MAX_WIDTH);
        layout.nav_width = layout
            .nav_width
            .clamp(metrics::NAVPANE_MIN_WIDTH, metrics::NAVPANE_MAX_WIDTH);
        layout.preview_width = layout.preview_width.max(metrics::PREVIEW_MIN_WIDTH);
        if layout != Self::get(cx) {
            cx.set_global(layout);
        }
    }

    /// The width of the side tabs, or nothing when tabs are along the top.
    pub fn side_width(&self) -> Pixels {
        match (self.side_tabs, self.tabs_collapsed) {
            (false, _) => Pixels::ZERO,
            (true, true) => metrics::TABSTRIP_WIDTH_COLLAPSED,
            (true, false) => self.tabs_width,
        }
    }

    /// How wide the content of a tab is in this window, when the navigation pane and the preview pane are beside it.
    ///
    /// A tab that arranges itself by its width asks here before it has been drawn once, so that its first frame is
    /// already the right one.
    pub fn tab_width(window: &Window, cx: &App) -> Pixels {
        let layout = cx.try_global::<Self>().copied().unwrap_or_default();
        layout.tab_width_in(window.viewport_size().width)
    }

    fn tab_width_in(&self, window_width: Pixels) -> Pixels {
        let fit = self.fit_width(window_width);
        let nav = if fit.nav_pane {
            // The line between the pane and the content is drawn in the content.
            self.nav_width + metrics::STROKE_WIDTH
        } else {
            Pixels::ZERO
        };
        window_width - self.side_width() - nav - fit.preview.unwrap_or(Pixels::ZERO)
    }

    /// Whether a window is wide enough for the preview pane, switched on or not.
    pub(crate) fn has_room_for_preview(&self, window: &Window) -> bool {
        let switched_on = Self {
            preview: true,
            ..*self
        };
        switched_on.fit(window).preview.is_some()
    }

    /// What there is room for in a window of this width.
    pub(crate) fn fit(&self, window: &Window) -> Fit {
        self.fit_width(window.viewport_size().width)
    }

    /// The rules of design-language.md section 3, "When the window is narrow".
    ///
    /// They are written for tabs along the top. Side tabs take their width away from everything else, so what counts is
    /// what is left of them.
    pub(crate) fn fit_width(&self, window_width: Pixels) -> Fit {
        let width = window_width - self.side_width();
        let preview_width = if width < metrics::BREAKPOINT_PREVIEW_SHRINKS {
            metrics::PREVIEW_NARROW_WIDTH
        } else {
            self.preview_width.min(width / 2.)
        };
        Fit {
            preview: (self.preview && width >= metrics::BREAKPOINT_PREVIEW_HIDES)
                .then_some(preview_width),
            command_names: width >= metrics::BREAKPOINT_COMMAND_LABELS,
            search_box: width >= metrics::BREAKPOINT_SEARCH,
            nav_pane: width >= metrics::BREAKPOINT_NAVPANE,
        }
    }
}

/// What a window of a certain width shows. The person's own settings stay as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    /// Width of the preview pane, if it is shown.
    pub(crate) preview: Option<Pixels>,
    /// Commands show their names.
    pub(crate) command_names: bool,
    /// The search box is a box. Otherwise it is a button.
    pub(crate) search_box: bool,
    /// The navigation pane is beside the list. Otherwise a button opens it over the list.
    pub(crate) nav_pane: bool,
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::*;

    #[test]
    fn panes_give_way_in_the_order_of_the_design() {
        let layout = ShellLayout {
            preview: true,
            ..ShellLayout::default()
        };
        let wide = layout.fit_width(px(1440.));
        assert_eq!(wide.preview, Some(px(360.)));
        assert!(wide.command_names && wide.search_box && wide.nav_pane);

        assert_eq!(layout.fit_width(px(1099.)).preview, Some(px(280.)));
        assert_eq!(layout.fit_width(px(959.)).preview, None);
        assert!(layout.fit_width(px(959.)).command_names);
        assert!(!layout.fit_width(px(859.)).command_names);
        assert!(layout.fit_width(px(859.)).search_box);
        assert!(!layout.fit_width(px(759.)).search_box);
        assert!(layout.fit_width(px(759.)).nav_pane);
        assert!(!layout.fit_width(px(719.)).nav_pane);
    }

    #[test]
    fn the_preview_never_takes_more_than_half() {
        let layout = ShellLayout {
            preview: true,
            preview_width: px(900.),
            ..ShellLayout::default()
        };
        assert_eq!(layout.fit_width(px(1200.)).preview, Some(px(600.)));
    }

    #[test]
    fn side_tabs_count_as_lost_width() {
        let layout = ShellLayout {
            side_tabs: true,
            ..ShellLayout::default()
        };
        assert!(!layout.fit_width(px(900.)).nav_pane);
    }
}
