//! The settings and what Bex remembers, for everything that runs on the main thread.
//!
//! Both are documents of `bex-settings`: reading and changing them never waits for the disk. Here they are GPUI globals,
//! so that a view can follow them: `cx.observe_global::<AppSettings>(..)`.

use std::sync::Arc;

use bex_settings::{DataFolder, Settings, State, Store};
use bex_ui::{ActiveTheme as _, Density, Theme, ThemeChoice};
use gpui::{App, AppContext as _, Global, px};

use crate::{ShellLayout, session};

/// The person's settings (ux-spec.md, section 18).
///
/// ```no_run
/// # use bex_workbench::AppSettings;
/// # fn example(cx: &mut gpui::App) {
/// let show_hidden = AppSettings::get(cx).show_hidden;
/// AppSettings::update(cx, |settings| settings.show_hidden = !show_hidden);
/// cx.observe_global::<AppSettings>(|cx| { /* read what you need again */ }).detach();
/// # }
/// ```
pub struct AppSettings(Store<Settings>);

impl Global for AppSettings {}

impl AppSettings {
    /// The settings now. Cheap.
    pub fn get(cx: &App) -> Arc<Settings> {
        cx.global::<Self>().0.get()
    }

    /// Changes settings. They apply at once, everybody who observes [`AppSettings`] hears of it, and they are saved half
    /// a second later. Does nothing when nothing is different.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        if cx.global::<Self>().0.update(change) {
            // Taking it for writing is what tells the observers.
            cx.global_mut::<Self>();
            apply(cx);
        }
    }

    /// The document itself, for threads other than the main one. Changes made through it are not announced.
    pub fn store(cx: &App) -> Store<Settings> {
        cx.global::<Self>().0.clone()
    }
}

/// What Bex remembers by itself: windows and tabs, pins, recent places.
pub struct AppState(Store<State>);

impl Global for AppState {}

impl AppState {
    /// What is remembered now. Cheap.
    pub fn get(cx: &App) -> Arc<State> {
        cx.global::<Self>().0.get()
    }

    /// Changes it. Everybody who observes [`AppState`] hears of it, and it is saved half a second later. Does nothing
    /// when nothing is different.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut State)) {
        if cx.global::<Self>().0.update(change) {
            cx.global_mut::<Self>();
        }
    }

    /// The document itself, for threads other than the main one. Changes made through it are not announced.
    pub fn store(cx: &App) -> Store<State> {
        cx.global::<Self>().0.clone()
    }
}

/// The settings and the state as read from the data folder. Make it on a thread of its own when Bex starts, so that the
/// main thread does not wait for the disk, and give it to [`init_saved`].
pub struct SavedFiles {
    settings: Store<Settings>,
    state: Store<State>,
}

impl SavedFiles {
    /// Reads two small files. Blocks.
    pub fn read(folder: &DataFolder) -> Self {
        Self {
            settings: folder.store(),
            state: folder.store(),
        }
    }

    /// Settings and a state that are kept only while the test runs.
    #[cfg(test)]
    pub(crate) fn in_memory(settings: Settings, state: State) -> Self {
        Self {
            settings: Store::in_memory(settings),
            state: Store::in_memory(state),
        }
    }

    /// The settings, for what has to be known before there is an [`App`].
    pub fn settings(&self) -> Arc<Settings> {
        self.settings.get()
    }
}

/// Until the data folder is read, and in tests: defaults that are not saved.
pub(crate) fn init_defaults(cx: &mut App) {
    cx.set_global(AppSettings(Store::in_memory(Settings::default())));
    cx.set_global(AppState(Store::in_memory(State::default())));
}

/// Takes over the settings and the state, applies them, and saves the arrangement of the window from now on. Call it once,
/// after [`crate::init`] and before the first window.
pub fn init_saved(files: SavedFiles, cx: &mut App) {
    cx.set_global(AppSettings(files.settings));
    cx.set_global(AppState(files.state));
    let state = AppState::get(cx);
    apply(cx);
    ShellLayout::update(cx, |layout| {
        let width = |saved: Option<f32>, now| {
            saved
                .filter(|width| width.is_finite() && *width > 0.)
                .map_or(now, px)
        };
        layout.nav_width = width(state.navigation_width, layout.nav_width);
        layout.preview_width = width(state.preview_width, layout.preview_width);
        layout.tabs_width = width(state.side_tabs_width, layout.tabs_width);
    });
    cx.observe_global::<ShellLayout>(remember_layout).detach();
    session::init(cx);
    // A setting is written before the window closes, and half a second is a long time then.
    cx.on_app_quit(|cx| {
        let (settings, state) = (AppSettings::store(cx), AppState::store(cx));
        cx.background_spawn(async move {
            settings.flush();
            state.flush();
        })
    })
    .detach();
}

/// Ctrl+Shift+Comma, the splitters and Alt+P change the arrangement directly. It is written down here.
fn remember_layout(cx: &mut App) {
    let layout = ShellLayout::get(cx);
    AppSettings::update(cx, |settings| {
        settings.tab_position = if layout.side_tabs {
            bex_settings::TabPosition::Side
        } else {
            bex_settings::TabPosition::Top
        };
        settings.side_tab_names = !layout.tabs_collapsed;
        settings.preview_pane = layout.preview;
    });
    AppState::update(cx, |state| {
        state.navigation_width = Some(layout.nav_width.into());
        state.preview_width = Some(layout.preview_width.into());
        state.side_tabs_width = Some(layout.tabs_width.into());
    });
}

/// Makes the window look as the settings say. What only one crate shows, such as hidden files, that crate observes itself.
fn apply(cx: &mut App) {
    let settings = AppSettings::get(cx);
    let choice = match settings.theme {
        bex_settings::Theme::System => ThemeChoice::System,
        bex_settings::Theme::Light => ThemeChoice::Light,
        bex_settings::Theme::Dark => ThemeChoice::Dark,
    };
    let density = match settings.row_height {
        bex_settings::RowHeight::Compact => Density::Compact,
        bex_settings::RowHeight::Default => Density::Default,
        bex_settings::RowHeight::Comfortable => Density::Comfortable,
    };
    if cx.theme().choice != choice {
        Theme::set_choice(choice, cx);
    }
    Theme::set_density(density, cx);
    Theme::set_still(settings.animation == bex_settings::Animation::Off, cx);
    ShellLayout::update(cx, |layout| {
        layout.side_tabs = settings.tab_position == bex_settings::TabPosition::Side;
        layout.tabs_collapsed = !settings.side_tab_names;
        layout.preview = settings.preview_pane;
    });
}
