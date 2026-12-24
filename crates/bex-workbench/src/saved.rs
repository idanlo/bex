//! The settings and what Bex remembers, for everything that runs on the main thread.
//!
//! Both are documents of `bex-settings`: reading and changing them never waits for the disk. Here they are GPUI globals,
//! so that a view can follow them: `cx.observe_global::<AppSettings>(..)`.

use std::sync::Arc;

use bex_settings::{
    Animation, DataFolder, RowHeight, Settings, State, Store, TabPosition, WinEOffer,
    WindowBackground,
};
use bex_ui::{ActiveTheme as _, Density, Theme, ThemeChoice};
use gpui::{App, Global, px};

use crate::{ShellLayout, offer, session};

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
        let earlier = Self::get(cx);
        if cx.global::<Self>().0.update(change) {
            // Taking it for writing is what tells the observers.
            cx.global_mut::<Self>();
            apply(Some(&earlier), cx);
        }
    }

    /// The document itself, for threads other than the main one. Changes made through it are not announced.
    pub fn store(cx: &App) -> Store<Settings> {
        cx.global::<Self>().0.clone()
    }
}

/// What Bex remembers by itself: windows and tabs, pins, recent places, which sections are closed.
///
/// Used like [`AppSettings`].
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
#[derive(Clone)]
pub struct SavedFiles {
    settings: Store<Settings>,
    state: Store<State>,
}

impl SavedFiles {
    /// Reads two small files. Blocks. Opens the preview pane if the settings are from before that was the default.
    pub fn read(folder: &DataFolder) -> Self {
        let settings: Store<Settings> = folder.store();
        settings.update(Settings::open_preview_once);
        Self {
            settings,
            state: folder.store(),
        }
    }

    /// Settings and a state that are forgotten when Bex ends, for tests.
    pub fn in_memory(settings: Settings, state: State) -> Self {
        Self {
            settings: Store::in_memory(settings),
            state: Store::in_memory(state),
        }
    }

    /// The settings, for what has to be known before there is an [`App`].
    pub fn settings(&self) -> Arc<Settings> {
        self.settings.get()
    }

    /// What Bex remembered, for the same.
    pub fn state(&self) -> Arc<State> {
        self.state.get()
    }

    /// Writes down what became of the offer to open Bex with Win+E, before there is an [`App`] or beside it.
    pub(crate) fn remember_offer(&self, mark: WinEOffer) {
        self.settings
            .update(|settings| offer::set_mark(mark, settings));
        self.state
            .update(|state| offer::set_mark_in_state(mark, state));
    }

    /// Writes what is not on disk yet, and waits for it. For the end of Bex: a setting can be changed right before the
    /// last window closes, and then nobody waits half a second.
    pub fn flush(&self) {
        self.settings.flush();
        self.state.flush();
    }
}

/// Defaults that are not saved.
impl Default for SavedFiles {
    fn default() -> Self {
        Self::in_memory(Settings::default(), State::default())
    }
}

/// The arrangement that settings and state know about. What differs from it is a change by the person.
struct KnownLayout(ShellLayout);

impl Global for KnownLayout {}

/// Until the data folder is read, and in tests: defaults that are not saved.
pub(crate) fn init_defaults(cx: &mut App) {
    let files = SavedFiles::default();
    cx.set_global(AppSettings(files.settings));
    cx.set_global(AppState(files.state));
    cx.set_global(KnownLayout(ShellLayout::get(cx)));
    cx.observe_global::<ShellLayout>(remember_layout).detach();
}

/// Takes over the settings and the state and applies them. From now on, what a person changes is saved, and so are the
/// windows with their tabs, for [`crate::open_session`]. Call it once,
/// after [`crate::init`] and before the first window, and [`SavedFiles::flush`] on a clone when Bex ends.
pub fn init_saved(files: SavedFiles, cx: &mut App) {
    cx.set_global(AppSettings(files.settings));
    cx.set_global(AppState(files.state));
    let state = AppState::get(cx);
    for_this_run(cx, |cx| {
        apply(None, cx);
        ShellLayout::update(cx, |layout| {
            let width = |saved: Option<f32>, now| match saved {
                Some(width) if width.is_finite() => px(width),
                _ => now,
            };
            layout.nav_width = width(state.navigation_width, layout.nav_width);
            layout.preview_width = width(state.preview_width, layout.preview_width);
            layout.tabs_width = width(state.side_tabs_width, layout.tabs_width);
        });
    });
    session::init(cx);
}

/// Changes the theme or the [`ShellLayout`] without saving it: for the environment variables of a test, which must not
/// end up in the settings. A setting that is changed later still applies.
pub fn for_this_run(cx: &mut App, change: impl FnOnce(&mut App)) {
    remember_layout(cx);
    change(cx);
    cx.set_global(KnownLayout(ShellLayout::get(cx)));
}

/// Ctrl+Shift+Comma, the splitters and Alt+P change the arrangement directly. It is written down here.
fn remember_layout(cx: &mut App) {
    let now = ShellLayout::get(cx);
    let known = std::mem::replace(&mut cx.global_mut::<KnownLayout>().0, now);
    if now == known {
        return;
    }
    AppSettings::update(cx, |settings| {
        if now.side_tabs != known.side_tabs {
            settings.tab_position = if now.side_tabs {
                TabPosition::Side
            } else {
                TabPosition::Top
            };
        }
        if now.tabs_collapsed != known.tabs_collapsed {
            settings.side_tab_names = !now.tabs_collapsed;
        }
        if now.preview != known.preview {
            settings.preview_pane = now.preview;
        }
    });
    AppState::update(cx, |state| {
        if now.nav_width != known.nav_width {
            state.navigation_width = Some(now.nav_width.into());
        }
        if now.preview_width != known.preview_width {
            state.preview_width = Some(now.preview_width.into());
        }
        if now.tabs_width != known.tabs_width {
            state.side_tabs_width = Some(now.tabs_width.into());
        }
    });
}

/// Makes the window look as the settings say, where they differ from `earlier`. What only one crate shows, such as hidden
/// files, that crate observes itself.
fn apply(earlier: Option<&Settings>, cx: &mut App) {
    let now = AppSettings::get(cx);
    let changed =
        |same: fn(&Settings, &Settings) -> bool| earlier.is_none_or(|earlier| !same(earlier, &now));
    if changed(|a, b| a.theme == b.theme) {
        let choice = match now.theme {
            bex_settings::Theme::System => ThemeChoice::System,
            bex_settings::Theme::Light => ThemeChoice::Light,
            bex_settings::Theme::Dark => ThemeChoice::Dark,
        };
        if cx.theme().choice != choice {
            Theme::set_choice(choice, cx);
        }
    }
    if changed(|a, b| a.window_background == b.window_background) {
        Theme::set_solid(now.window_background == WindowBackground::Solid, cx);
    }
    if changed(|a, b| a.row_height == b.row_height) {
        let density = match now.row_height {
            RowHeight::Compact => Density::Compact,
            RowHeight::Default => Density::Default,
            RowHeight::Comfortable => Density::Comfortable,
        };
        Theme::set_density(density, cx);
    }
    if changed(|a, b| a.animation == b.animation) {
        Theme::set_still(now.animation == Animation::Off, cx);
    }
    let position = changed(|a, b| a.tab_position == b.tab_position);
    let names = changed(|a, b| a.side_tab_names == b.side_tab_names);
    let preview = changed(|a, b| a.preview_pane == b.preview_pane);
    ShellLayout::update(cx, |layout| {
        if position {
            layout.side_tabs = now.tab_position == TabPosition::Side;
        }
        if names {
            layout.tabs_collapsed = !now.side_tab_names;
        }
        if preview {
            layout.preview = now.preview_pane;
        }
    });
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    fn start(files: &SavedFiles, cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::System, cx);
            crate::init(cx);
            init_saved(files.clone(), cx);
        });
    }

    fn unusual() -> SavedFiles {
        let settings = Settings {
            theme: bex_settings::Theme::Dark,
            row_height: RowHeight::Compact,
            animation: Animation::Off,
            tab_position: TabPosition::Side,
            preview_pane: false,
            ..Settings::default()
        };
        let state = State {
            navigation_width: Some(300.),
            // Written by hand, or by a Bex on a wall of screens.
            preview_width: Some(f32::INFINITY),
            side_tabs_width: Some(1e9),
            ..State::default()
        };
        SavedFiles::in_memory(settings, state)
    }

    #[gpui::test]
    fn the_window_comes_up_as_it_was(cx: &mut TestAppContext) {
        let files = unusual();
        let (settings, state) = (files.settings.get(), files.state.get());
        start(&files, cx);
        cx.update(|cx| {
            let theme = cx.theme();
            assert_eq!(theme.choice, ThemeChoice::Dark);
            assert_eq!(theme.density, Density::Compact);
            assert!(cx.reduce_motion());
            let layout = ShellLayout::get(cx);
            assert!(layout.side_tabs && !layout.tabs_collapsed && !layout.preview);
            assert_eq!(layout.nav_width, px(300.));
            assert_eq!(layout.preview_width, ShellLayout::default().preview_width);
            assert_eq!(layout.tabs_width, bex_ui::metrics::TABSTRIP_MAX_WIDTH);
        });
        cx.run_until_parked();
        assert_eq!(files.settings.get(), settings, "a start changes nothing");
        assert_eq!(files.state.get(), state);
    }

    /// Starts Bex on a data folder and says whether the preview pane is open. `then` is what the person does.
    fn pane_after_start(
        folder: &std::path::Path,
        cx: &mut TestAppContext,
        then: impl FnOnce(&mut App),
    ) -> bool {
        let files = SavedFiles::read(&DataFolder::at(folder));
        let mut app = cx.new_app(); // as a process of its own
        start(&files, &mut app);
        let open = app.update(|cx| ShellLayout::get(cx).preview);
        app.update(then);
        app.run_until_parked();
        files.flush();
        open
    }

    fn close_pane(cx: &mut App) {
        ShellLayout::update(cx, |layout| layout.preview = false);
    }

    /// Every setting is in a file of 0.1.3, once one has been changed.
    fn file_of_0_1_3(folder: &std::path::Path, preview_pane: bool) -> std::path::PathBuf {
        let mut old = serde_json::to_value(Settings {
            theme: bex_settings::Theme::Dark,
            preview_pane,
            ..Settings::default()
        })
        .unwrap();
        old.as_object_mut()
            .unwrap()
            .remove("preview_pane_opened_once")
            .unwrap();
        let file = folder.join("settings.json");
        std::fs::write(&file, old.to_string()).unwrap();
        file
    }

    #[gpui::test]
    fn the_preview_pane_is_open_at_the_first_start(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        assert!(pane_after_start(folder.path(), cx, |_| {}));
        let file = folder.path().join("settings.json");
        assert!(!file.exists(), "a start alone writes no settings");
        assert!(pane_after_start(folder.path(), cx, close_pane));
        assert!(!pane_after_start(folder.path(), cx, |_| {}));
        assert!(!pane_after_start(folder.path(), cx, |_| {}));
    }

    #[gpui::test]
    fn it_opens_once_for_whoever_had_an_older_bex(cx: &mut TestAppContext) {
        for was_open in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            file_of_0_1_3(folder.path(), was_open);
            assert!(pane_after_start(folder.path(), cx, |_| {}));
            assert!(pane_after_start(folder.path(), cx, close_pane));
            assert!(!pane_after_start(folder.path(), cx, |_| {}));
            // Another setting does not bring it back.
            assert!(!pane_after_start(folder.path(), cx, |cx| {
                assert_eq!(cx.theme().choice, ThemeChoice::Dark, "the rest stays");
                AppSettings::update(cx, |settings| settings.show_hidden = true);
            }));
            assert!(!pane_after_start(folder.path(), cx, |cx| {
                AppSettings::update(cx, |settings| settings.preview_pane = true);
            }));
            assert!(pane_after_start(folder.path(), cx, |_| {}));
        }
    }

    #[gpui::test]
    fn it_opens_once_also_if_the_settings_are_damaged(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        // One bad value costs only itself, and an old file stays an old one.
        let file = file_of_0_1_3(folder.path(), false);
        let text = std::fs::read_to_string(&file).unwrap();
        let bad = text.replace(
            r#""terminal_text_size":13"#,
            r#""terminal_text_size":"big""#,
        );
        assert_ne!(bad, text);
        std::fs::write(&file, bad).unwrap();
        assert!(pane_after_start(folder.path(), cx, |cx| {
            assert_eq!(cx.theme().choice, ThemeChoice::Dark, "the rest stays");
            close_pane(cx);
        }));
        assert!(!pane_after_start(folder.path(), cx, |_| {}));
        // A closed pane survives damage beside it.
        let text = std::fs::read_to_string(&file).unwrap();
        let bad = text.replace(
            r#""terminal_text_size": 13"#,
            r#""terminal_text_size": "big""#,
        );
        assert_ne!(bad, text);
        std::fs::write(&file, bad).unwrap();
        assert!(!pane_after_start(folder.path(), cx, |_| {}));
        // Nothing of this can be read: it is moved aside, and Bex begins with defaults.
        std::fs::write(&file, "{ torn").unwrap();
        assert!(pane_after_start(folder.path(), cx, close_pane));
        assert!(folder.path().join("settings.corrupt.json").exists());
        assert!(!pane_after_start(folder.path(), cx, |_| {}));
    }

    #[gpui::test]
    fn what_a_person_arranges_is_kept(cx: &mut TestAppContext) {
        let files = SavedFiles::default();
        start(&files, cx);
        cx.update(|cx| {
            ShellLayout::update(cx, |layout| {
                layout.side_tabs = true;
                layout.nav_width = px(280.);
            });
        });
        assert_eq!(files.settings.get().tab_position, TabPosition::Side);
        assert!(files.settings.get().side_tab_names);
        let state = files.state.get();
        assert_eq!(state.navigation_width, Some(280.));
        assert_eq!(state.preview_width, None, "nobody touched it");
    }

    #[gpui::test]
    fn a_setting_applies_at_once_and_is_announced(cx: &mut TestAppContext) {
        let files = SavedFiles::default();
        start(&files, cx);
        let told = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let told = told.clone();
            cx.observe_global::<AppSettings>(move |_| told.set(told.get() + 1))
                .detach();
        });
        cx.update(|cx| {
            AppSettings::update(cx, |settings| {
                settings.tab_position = TabPosition::Side;
                settings.theme = bex_settings::Theme::Light;
            });
            assert!(ShellLayout::get(cx).side_tabs);
            assert_eq!(cx.theme().choice, ThemeChoice::Light);
        });
        assert_eq!(told.get(), 1);
        cx.update(|cx| AppSettings::update(cx, |settings| settings.preview_pane = true));
        assert_eq!(told.get(), 1, "it was on already");
    }

    #[gpui::test]
    fn what_is_only_for_this_run_is_not_saved(cx: &mut TestAppContext) {
        let files = unusual();
        let settings = files.settings.get();
        start(&files, cx);
        cx.update(|cx| {
            for_this_run(cx, |cx| {
                Theme::set_choice(ThemeChoice::Light, cx);
                ShellLayout::update(cx, |layout| {
                    (layout.side_tabs, layout.preview) = (false, true);
                });
            });
        });
        assert_eq!(files.settings.get(), settings);
        cx.update(|cx| {
            // Something else changes. It neither brings the saved theme back nor writes the layout of this run down.
            ShellLayout::update(cx, |layout| layout.tabs_collapsed = true);
            AppSettings::update(cx, |settings| settings.row_height = RowHeight::Default);
            assert_eq!(cx.theme().choice, ThemeChoice::Light);
        });
        let saved = files.settings.get();
        assert_eq!(saved.theme, bex_settings::Theme::Dark);
        assert_eq!(saved.tab_position, TabPosition::Side);
        assert!(!saved.preview_pane && !saved.side_tab_names);
    }
}
