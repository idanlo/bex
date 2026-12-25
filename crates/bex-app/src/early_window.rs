//! The window that stands on the screen until Bex's own one is there: its place, its frame and its surfaces, without
//! anything on them.
//!
//! Windows, the graphics driver and GPUI need most of the time of a start, and nothing of ours makes them faster. A window
//! without Direct3D is there long before them. A thread of its own makes it, so the main thread neither waits for it nor
//! is held up by it, and takes it away right after the real one was shown on top of it.
//!
//! It is a stand-in and no more: no button on the taskbar, not in Alt+Tab, and no answer to keys and
//! clicks, except that a click brings Bex to the front. Where it might look different from the real window it doesn't
//! come: see [`plan`].

use bex_settings::{DataFolder, Document as _, Settings, State, TabPosition, WindowState};
use bex_ui::{AccentRamp, Colors, Sizes, ThemeChoice, ThemeMode, metrics};
use gpui::{Bounds, DevicePixels, Hsla, Pixels, Size, point, px, rgb, size};
use serde::de::DeserializeOwned;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{close, follow, open};

/// Bex runs on the Mac for development only.
#[cfg(not(windows))]
pub fn open(folder: &DataFolder, for_a_place: bool) {
    let _ = (
        (folder, for_a_place),
        plan as fn(_, _, _, _) -> _,
        surfaces as fn(_, _, _) -> _,
    );
}

#[cfg(not(windows))]
pub fn follow(_: &mut gpui::App) {}

#[cfg(not(windows))]
pub fn close() {}

/// A monitor. The logical places are those that GPUI gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Screen {
    physical: Bounds<DevicePixels>,
    /// Without the taskbar.
    work: Bounds<DevicePixels>,
    scale: f32,
    is_main: bool,
}

impl Screen {
    fn logical(&self) -> Bounds<Pixels> {
        self.physical.to_pixels(self.scale)
    }

    fn logical_work(&self) -> Bounds<Pixels> {
        self.work.to_pixels(self.scale)
    }
}

/// How the window will look.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    /// Where its visible frame goes. For a maximized one that is its place when it is made smaller again.
    frame: Bounds<DevicePixels>,
    scale: f32,
    /// The place it fills when it is maximized.
    maximized: Option<Bounds<DevicePixels>>,
    /// What the person has chosen. `System` is asked for later.
    theme: ThemeChoice,
    /// The person wants no Mica, whatever Windows can draw.
    solid: bool,
    /// Width of the tabs down the side. `None`: they are along the top.
    side_tabs: Option<Pixels>,
    navigation: Pixels,
    /// The tab in front shows files, so there is a command bar, and the list below it.
    files: bool,
}

/// Works out where the window of this start will be, and what it will look like, as [`bex_workbench::open_session`] does.
///
/// `for_a_place`: Bex is started with something to open, which is then in front instead of the tab of last time.
///
/// `None` when that can't be known here. It is then better to show nothing than a window that jumps.
fn plan(settings: &Settings, state: &State, screens: &[Screen], for_a_place: bool) -> Option<Plan> {
    let window = state.windows.last();
    let place = window.and_then(|window| place(window, screens));
    let (frame, scale, maximized) = match place {
        Some((bounds, maximized)) => {
            // GPUI moves a window that Windows would put on another monitor than this one.
            let screen = screen_for(bounds, screens)?;
            let frame = bounds.to_device_pixels(screen.scale);
            let on = |screen: &Screen| area(screen.physical.intersect(&frame));
            let most = screens.iter().map(on).max()?;
            if on(screen) == 0 || on(screen) != most {
                return None;
            }
            (frame, screen.scale, maximized.then_some(screen.work))
        }
        None => {
            let screen = screens.iter().find(|screen| screen.is_main)?;
            let work = screen.logical_work();
            let usual = size(px(1180.), px(760.)).min(&work.size);
            let middle = Bounds::centered_at(work.center(), usual);
            let origin = point(middle.left().max(work.left()), middle.top().max(work.top()));
            let frame = Bounds::new(origin, usual).to_device_pixels(screen.scale);
            (frame, screen.scale, None)
        }
    };
    let width = |saved: Option<f32>, usual: Pixels, least: Pixels, most: Pixels| {
        let saved = saved.filter(|width| width.is_finite()).map(px);
        saved.unwrap_or(usual).clamp(least, most)
    };
    let side_tabs = (settings.tab_position == TabPosition::Side).then(|| {
        if settings.side_tab_names {
            width(
                state.side_tabs_width,
                metrics::TABSTRIP_WIDTH,
                metrics::TABSTRIP_MIN_WIDTH,
                metrics::TABSTRIP_MAX_WIDTH,
            )
        } else {
            metrics::TABSTRIP_WIDTH_COLLAPSED
        }
    });
    let tab = window
        .filter(|_| settings.reopen_tabs)
        .and_then(|window| window.tabs.get(window.active));
    Some(Plan {
        frame,
        scale,
        maximized,
        theme: match settings.theme {
            bex_settings::Theme::System => ThemeChoice::System,
            bex_settings::Theme::Light => ThemeChoice::Light,
            bex_settings::Theme::Dark => ThemeChoice::Dark,
        },
        solid: settings.window_background == bex_settings::WindowBackground::Solid,
        side_tabs,
        navigation: width(
            state.navigation_width,
            metrics::NAVPANE_WIDTH,
            metrics::NAVPANE_MIN_WIDTH,
            metrics::NAVPANE_MAX_WIDTH,
        ),
        files: for_a_place || tab.is_none_or(|tab| tab.kind == bex_browser::KIND),
    })
}

/// The place that a window had, if enough of its title bar is still on a screen, and whether it was maximized.
fn place(window: &WindowState, screens: &[Screen]) -> Option<(Bounds<Pixels>, bool)> {
    let numbers = [window.x, window.y, window.width, window.height];
    if numbers.iter().any(|n| !n.is_finite()) || window.width < 100. || window.height < 100. {
        return None;
    }
    let bounds = Bounds::new(
        point(px(window.x), px(window.y)),
        size(px(window.width), px(window.height)),
    );
    let title_bar = Bounds::new(bounds.origin, size(bounds.size.width, px(24.)));
    let is_within_reach = screens.iter().any(|screen| {
        let seen = screen.logical_work().intersect(&title_bar);
        seen.size.width >= px(80.) && seen.size.height >= px(12.)
    });
    is_within_reach.then_some((bounds, window.maximized))
}

/// The screen with the middle of the window, or the first that has some of it.
fn screen_for(bounds: Bounds<Pixels>, screens: &[Screen]) -> Option<&Screen> {
    let has_middle = |screen: &&Screen| screen.logical().contains(&bounds.center());
    let has_some = |screen: &&Screen| screen.logical().intersects(&bounds);
    (screens.iter().find(has_middle)).or_else(|| screens.iter().find(has_some))
}

fn area(bounds: Bounds<DevicePixels>) -> i64 {
    i64::from(bounds.size.width.0.max(0)) * i64::from(bounds.size.height.0.max(0))
}

/// What stands behind the tabs in the first picture of the real window.
///
/// Windows begins every Mica with a plain grey, the one of a window that is not in front, and lets the wallpaper's
/// colours in over 0.2 s (seen on 24H2). So the early window has that grey and no Mica: with it, the title bar would go
/// from the wallpaper's colours back to grey as the real window comes.
fn backdrop(look: Look, colors: &Colors) -> Hsla {
    match look {
        Look { mica: false, .. } => colors.solid_background_fill_color_base_alt,
        Look {
            mode: ThemeMode::Light,
            ..
        } => rgb(0xE8E8E8).into(),
        Look {
            mode: ThemeMode::Dark,
            ..
        } => rgb(0x202020).into(),
    }
}

/// What is painted into a client area of this size, from the back to the front. The first one covers everything.
fn surfaces(
    plan: &Plan,
    client: Size<DevicePixels>,
    look: Look,
) -> Vec<(Bounds<DevicePixels>, Hsla)> {
    let colors = Colors::new(look.mode, &AccentRamp::default());
    let whole = Bounds::new(point(px(0.), px(0.)), client.to_pixels(plan.scale));
    let from = |left: Pixels, top: Pixels| {
        let corner = whole.bottom_right();
        Bounds::from_corners(point(left, top), corner)
    };
    let (left, top) = match plan.side_tabs {
        Some(width) => (width, px(0.)),
        None => (px(0.), metrics::TITLEBAR_HEIGHT),
    };
    let below = top + metrics::NAVROW_HEIGHT;
    let row = Bounds::new(
        point(left, top),
        size(whole.size.width - left, metrics::NAVROW_HEIGHT),
    );
    let mut all = vec![
        (whole, backdrop(look, &colors)),
        (row, colors.layer_on_mica_base_alt_fill_color_default),
        (from(left, below), colors.surface_chrome),
    ];
    if plan.files {
        let has_navigation = whole.size.width - left >= metrics::BREAKPOINT_NAVPANE;
        let beside = if has_navigation {
            plan.navigation
        } else {
            px(0.)
        };
        let mut list = from(left + beside, below + metrics::COMMANDBAR_HEIGHT);
        let status = Sizes::new(bex_ui::Density::Default, 1.).statusbar_height;
        list.size.height -= status;
        all.push((list, colors.surface_content));
    }
    // As GPUI does: each edge goes to the nearest pixel.
    let pixels = |at: Pixels| DevicePixels((f32::from(at) * plan.scale).round() as i32);
    let edges = |bounds: Bounds<Pixels>| {
        Bounds::from_corners(bounds.origin.map(pixels), bounds.bottom_right().map(pixels))
    };
    all.into_iter()
        .map(|(bounds, color)| (edges(bounds), color))
        .filter(|(bounds, _)| bounds.size.width.0 > 0 && bounds.size.height.0 > 0)
        .collect()
}

/// What Windows says about the window.
#[derive(Clone, Copy)]
struct Look {
    mode: ThemeMode,
    mica: bool,
}

/// One of the two files. Only looks: a damaged one is for the thread that reads them for Bex to repair, and `None` here.
fn read<T: DeserializeOwned + Default>(folder: &DataFolder, file: &str) -> Option<T> {
    match std::fs::read(folder.path().join(file)) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(error) => (error.kind() == std::io::ErrorKind::NotFound).then(T::default),
    }
}

/// The settings and the state of last time, with what the variables of this run change. Blocks for two small files.
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only Windows has the window")
)]
fn saved(folder: &DataFolder) -> Option<(Settings, State)> {
    let mut settings: Settings = read(folder, Settings::FILE)?;
    let state = read(folder, State::FILE)?;
    if let Ok(theme) = std::env::var("BEX_THEME") {
        settings.theme = match ThemeChoice::parse(&theme) {
            ThemeChoice::System => bex_settings::Theme::System,
            ThemeChoice::Light => bex_settings::Theme::Light,
            ThemeChoice::Dark => bex_settings::Theme::Dark,
        };
    }
    for word in crate::layout_words() {
        match word.as_str() {
            "top" => settings.tab_position = TabPosition::Top,
            "side" | "collapsed" => {
                settings.tab_position = TabPosition::Side;
                settings.side_tab_names = word == "side";
            }
            _ => {}
        }
    }
    Some((settings, state))
}

#[cfg(test)]
mod tests {
    use bex_settings::TabState;

    use super::*;

    fn physical(x: i32, y: i32, width: i32, height: i32) -> Bounds<DevicePixels> {
        Bounds::new(
            point(DevicePixels(x), DevicePixels(y)),
            size(DevicePixels(width), DevicePixels(height)),
        )
    }

    /// A laptop at 150% with a taskbar, and a screen at 100% on its left.
    fn screens() -> [Screen; 2] {
        [
            Screen {
                physical: physical(0, 0, 2880, 1800),
                work: physical(0, 0, 2880, 1728),
                scale: 1.5,
                is_main: true,
            },
            Screen {
                physical: physical(-1920, 0, 1920, 1080),
                work: physical(-1920, 0, 1920, 1032),
                scale: 1.,
                is_main: false,
            },
        ]
    }

    fn state(x: f32, y: f32, width: f32, height: f32) -> State {
        State {
            windows: vec![
                WindowState::default(),
                WindowState {
                    x,
                    y,
                    width,
                    height,
                    ..WindowState::default()
                },
            ],
            ..State::default()
        }
    }

    #[test]
    fn it_stands_where_the_last_window_was() {
        let settings = Settings::default();
        let there = |state: &State| plan(&settings, state, &screens(), false).expect("a place");
        let on_main = there(&state(100., 60., 1000., 700.));
        assert_eq!(on_main.frame, physical(150, 90, 1500, 1050));
        assert_eq!((on_main.scale, on_main.maximized), (1.5, None));
        let mut left = state(-1800., 20., 900., 600.);
        left.windows[1].maximized = true;
        let left = there(&left);
        assert_eq!(left.frame, physical(-1800, 20, 900, 600));
        let work = physical(-1920, 0, 1920, 1032);
        assert_eq!((left.scale, left.maximized), (1., Some(work)));
    }

    #[test]
    fn it_stands_in_the_middle_of_the_main_screen_otherwise() {
        let settings = Settings::default();
        let middle = physical(555, 294, 1770, 1140);
        let gone = state(9000., 60., 1000., 700.);
        let odd = state(f32::NAN, 60., 1000., 700.);
        let none = state(0., 0., 0., 0.);
        for state in [State::default(), gone, odd, none] {
            let plan = plan(&settings, &state, &screens(), false).expect("a place");
            assert_eq!((plan.frame, plan.maximized), (middle, None));
        }
        // A window is no larger than its screen.
        let small = [Screen {
            physical: physical(0, 0, 1024, 768),
            work: physical(0, 0, 1024, 720),
            scale: 1.,
            is_main: true,
        }];
        let plan = plan(&settings, &State::default(), &small, false).expect("a place");
        assert_eq!(plan.frame, physical(0, 0, 1024, 720));
    }

    #[test]
    fn it_does_not_come_where_the_place_is_not_certain() {
        let settings = Settings::default();
        assert_eq!(plan(&settings, &State::default(), &[], false), None);
        // In logical pixels there is a gap between a main screen at 150% and one at 100% on its right. The middle of this
        // window is in it, and GPUI would put it somewhere else.
        let mut right = screens();
        right[1].physical.origin.x = DevicePixels(2880);
        right[1].work.origin.x = DevicePixels(2880);
        let between = state(1900., 10., 1100., 600.);
        assert_eq!(plan(&settings, &between, &right, false), None);
    }

    #[test]
    fn a_damaged_file_means_no_early_window() {
        let folder = tempfile::tempdir().unwrap();
        let data = DataFolder::at(folder.path());
        assert!(
            read::<Settings>(&data, Settings::FILE).is_some(),
            "defaults"
        );
        std::fs::write(folder.path().join(Settings::FILE), "{\"theme\": 5}").unwrap();
        assert!(read::<Settings>(&data, Settings::FILE).is_none());
        assert_eq!(
            std::fs::read(folder.path().join(Settings::FILE)).unwrap(),
            b"{\"theme\": 5}",
            "it is left for the store to save"
        );
    }

    #[test]
    fn it_has_the_surfaces_of_the_window() {
        let settings = Settings::default();
        let mut state = state(100., 60., 1000., 700.);
        let mut plan = plan(&settings, &state, &screens(), false).expect("a place");
        let client = size(DevicePixels(1500), DevicePixels(1050));
        let look = Look {
            mode: ThemeMode::Dark,
            mica: true,
        };
        let colors = Colors::new(ThemeMode::Dark, &AccentRamp::default());
        let whole = physical(0, 0, 1500, 1050);
        let on_mica = surfaces(&plan, client, look);
        assert_eq!(
            on_mica,
            [
                (whole, rgb(0x202020).into()),
                (
                    physical(0, 60, 1500, 66),
                    colors.layer_on_mica_base_alt_fill_color_default
                ),
                (physical(0, 126, 1500, 924), colors.surface_chrome),
                (physical(372, 186, 1128, 828), colors.surface_content),
            ]
        );
        let solid = Look {
            mica: false,
            ..look
        };
        let painted = surfaces(&plan, client, solid);
        let own = colors.solid_background_fill_color_base_alt;
        assert_eq!(painted[0], (whole, own), "its own colour without Mica");
        assert_eq!(painted[1..], on_mica[1..]);
        plan.side_tabs = Some(px(200.));
        let side = surfaces(&plan, client, look);
        assert_eq!(side[1].0, physical(300, 0, 1200, 66));
        assert_eq!(side[2].0, physical(300, 66, 1200, 984));

        // A tab that has no list.
        state.windows[1].tabs = vec![TabState {
            kind: "settings".into(),
            location: None,
            data: serde_json::Value::Null,
        }];
        let other = super::plan(&settings, &state, &screens(), false).expect("a place");
        assert_eq!(surfaces(&other, client, look).len(), 3);
        let place = super::plan(&settings, &state, &screens(), true).expect("a place");
        assert_eq!(
            surfaces(&place, client, look),
            on_mica,
            "a folder is opened"
        );
    }
}
