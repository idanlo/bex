//! Settings that apply, and windows that come back.

use std::time::Duration;

use bex_settings::{NewTab, Settings, State};

use super::*;
use crate::session::open_in_last_window;

/// A window with these tabs in a Bex that remembers, and that knew this before.
fn remembering(
    tabs: &[&str],
    settings: Settings,
    state: State,
    cx: &mut TestAppContext,
) -> Fixture {
    Fixture::with(tabs, cx, |cx| {
        init_saved(SavedFiles::in_memory(settings, state), cx);
    })
}

/// The tabs of each window as they were written down.
fn written(fixture: &mut Fixture) -> Vec<Vec<String>> {
    fixture.wait(Duration::from_millis(400));
    let state = fixture.cx.update(|_, cx| AppState::get(cx));
    let tabs = |window: &bex_settings::WindowState| {
        let places = window.tabs.iter().filter_map(|tab| tab.location.as_ref());
        places.map(|place| path_of(&place.0)).collect()
    };
    state.windows.iter().map(tabs).collect()
}

fn all_titles(fixture: &mut Fixture) -> Vec<Vec<String>> {
    fixture.cx.update(|_, cx| {
        let windows = Workbench::all(cx);
        let titles = windows.iter().map(|window| window.read(cx).tab_titles(cx));
        titles
            .map(|titles| titles.iter().map(ToString::to_string).collect())
            .collect()
    })
}

#[gpui::test]
fn tabs_come_back(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b"], Settings::default(), State::default(), cx);
    assert_eq!(written(&mut fixture), [["a", "b"]]);
    fixture.keys("ctrl-2 ctrl-t");
    fixture
        .tab(2)
        .update(&mut fixture.cx, |tab, cx| tab.go("users/sam", cx));
    assert_eq!(written(&mut fixture), [["a", "b", "users/sam"]]);
    let state = fixture.cx.update(|_, cx| AppState::get(cx));
    assert_eq!(state.windows[0].active, 2);
    let recent: Vec<_> = state
        .recent_locations
        .iter()
        .map(|place| path_of(&place.0))
        .collect();
    assert_eq!(recent[..2], ["users/sam", "home"]);

    // The next start.
    let opening = fixture
        .cx
        .update(|_, cx| open_session(LaunchRequest::default(), cx));
    opening.detach();
    fixture.cx.run_until_parked();
    assert_eq!(all_titles(&mut fixture)[1], ["a", "b", "sam"]);
    fixture.cx.update(|_, cx| {
        let restored = Workbench::all(cx)[1].read(cx);
        assert_eq!(restored.active_index(), 2);
        let loaded: Vec<_> = restored
            .tabs()
            .map(|tab| {
                tab.view()
                    .downcast::<TestTab>()
                    .expect("a test tab")
                    .read(cx)
                    .loaded
            })
            .collect();
        assert_eq!(
            loaded,
            [false, false, true],
            "only the one in front is read"
        );
    });
}

#[gpui::test]
fn the_tabs_of_a_window_that_was_closed_come_back(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b"], Settings::default(), State::default(), cx);
    // Closed at once, before anything was written.
    fixture.act(|workbench, window, cx| {
        workbench.open_location(place("c"), None, OpenIn::NewTab, window, cx);
        Workbench::close_window(window, cx);
    });
    assert!(!fixture.window_exists());
    let state = cx.update(|cx| AppState::get(cx));
    assert_eq!(state.windows.len(), 1);
    assert_eq!(state.windows[0].tabs.len(), 3);
}

#[gpui::test]
fn several_windows_come_back(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a"], Settings::default(), State::default(), cx);
    fixture.keys("ctrl-n");
    let mut all = written(&mut fixture);
    assert_eq!(all, [["a"], ["a"]]);
    let opening = fixture
        .cx
        .update(|_, cx| open_session(LaunchRequest::default(), cx));
    opening.detach();
    fixture.cx.run_until_parked();
    fixture.wait(Duration::from_secs(1));
    all = all_titles(&mut fixture);
    assert_eq!(all.len(), 4, "{all:?}");
}

#[gpui::test]
fn the_window_that_was_in_front_is_in_front_again(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a"], Settings::default(), State::default(), cx);
    written(&mut fixture);
    let opening = fixture.cx.update(|_, cx| {
        AppState::update(cx, |state| {
            let window = state.windows[0].clone();
            state.windows.clear();
            for name in ["back", "middle", "front"] {
                let mut window = window.clone();
                window.tabs[0].location = Some(place(name).into());
                state.windows.push(window);
            }
        });
        open_session(LaunchRequest::default(), cx)
    });
    opening.detach();
    fixture.cx.run_until_parked();
    fixture.wait(Duration::from_secs(1));
    // "a" is the window of this test. The next start has to find the same order.
    let all = written(&mut fixture);
    assert_eq!(all, [["back"], ["middle"], ["a"], ["front"]]);
}

#[gpui::test]
fn without_reopening_there_is_one_new_tab(cx: &mut TestAppContext) {
    let settings = Settings {
        reopen_tabs: false,
        new_tab: NewTab::Folder(place("work").into()),
        ..Settings::default()
    };
    let mut fixture = remembering(&["a", "b"], settings, State::default(), cx);
    written(&mut fixture);
    let opening = fixture
        .cx
        .update(|_, cx| open_session(LaunchRequest::default(), cx));
    opening.detach();
    fixture.cx.run_until_parked();
    assert_eq!(all_titles(&mut fixture)[1], ["work"]);

    fixture.keys("ctrl-t");
    assert_eq!(fixture.titles(), ["a", "b", "work"]);
    fixture.cx.update(|_, cx| {
        AppSettings::update(cx, |settings| settings.new_tab = NewTab::SameAsCurrent);
    });
    fixture.keys("ctrl-1 ctrl-t");
    assert_eq!(fixture.titles()[3], "a (C:)");
}

#[gpui::test]
fn closed_tabs_can_be_opened_again_after_a_restart(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b", "c"], Settings::default(), State::default(), cx);
    fixture.keys("ctrl-2 ctrl-w");
    let state = fixture.cx.update(|_, cx| AppState::get(cx));
    assert_eq!(state.closed_tabs.len(), 1);
    fixture.keys("ctrl-n");
    fixture.cx.update(|_, cx| {
        let windows = Workbench::all(cx);
        assert!(windows[1].read(cx).has_closed_tabs(cx));
    });
    fixture.keys("ctrl-shift-t");
    assert_eq!(fixture.titles(), ["a", "c", "b"]);
    let state = fixture.cx.update(|_, cx| AppState::get(cx));
    assert!(state.closed_tabs.is_empty());
}

#[gpui::test]
fn all_windows_share_the_closed_tabs(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b"], Settings::default(), State::default(), cx);
    fixture.keys("ctrl-n");
    let has = |fixture: &mut Fixture| -> Vec<bool> {
        fixture.cx.update(|_, cx| {
            let windows = Workbench::all(cx);
            let has = windows.iter().map(|w| w.read(cx).has_closed_tabs(cx));
            has.collect()
        })
    };
    assert_eq!(has(&mut fixture), [false, false]);
    fixture.keys("ctrl-2 ctrl-w");
    assert_eq!(
        has(&mut fixture),
        [true, true],
        "also in the one that was open"
    );
    let other = fixture.cx.update(|_, cx| Workbench::all(cx)[1].clone());
    let window = fixture.cx.update(|_, cx| {
        let windows = cx.windows();
        let of_other = |window: &gpui::AnyWindowHandle| {
            let found = window.update(cx, |_, window, cx| Workbench::of(window, cx));
            found.ok().flatten() == Some(other.clone())
        };
        windows.into_iter().find(of_other).expect("its window")
    });
    window
        .update(&mut fixture.cx, |_, window, cx| {
            other.update(cx, |other, cx| other.reopen_closed_tab(window, cx));
        })
        .expect("a window");
    fixture.settle();
    assert_eq!(all_titles(&mut fixture), [vec!["a"], vec!["a", "b"]]);
    assert_eq!(has(&mut fixture), [false, false]);
    fixture.keys("ctrl-shift-t");
    assert_eq!(fixture.titles(), ["a"], "it is not opened twice");
}

#[gpui::test]
fn the_arrangement_is_a_setting(cx: &mut TestAppContext) {
    let settings = Settings {
        tab_position: bex_settings::TabPosition::Side,
        preview_pane: false,
        ..Settings::default()
    };
    let state = State {
        navigation_width: Some(300.),
        preview_width: Some(f32::NAN),
        ..State::default()
    };
    let mut fixture = remembering(&["a"], settings, state, cx);
    let layout = fixture.cx.update(|_, cx| ShellLayout::get(cx));
    assert!(layout.side_tabs && !layout.preview);
    assert_eq!(layout.nav_width, px(300.));
    assert_eq!(layout.preview_width, ShellLayout::default().preview_width);

    // Changed with a key, it is saved. Changed in the settings, it shows.
    fixture.keys("ctrl-shift-,");
    let settings = fixture.cx.update(|_, cx| AppSettings::get(cx));
    assert_eq!(settings.tab_position, bex_settings::TabPosition::Top);
    fixture.cx.update(|_, cx| {
        AppSettings::update(cx, |settings| {
            settings.preview_pane = true;
            settings.theme = bex_settings::Theme::Light;
            settings.row_height = bex_settings::RowHeight::Compact;
            settings.animation = bex_settings::Animation::Off;
        });
    });
    fixture.settle();
    fixture.cx.update(|_, cx| {
        use bex_ui::ActiveTheme as _;
        assert!(ShellLayout::get(cx).preview);
        assert_eq!(cx.theme().choice, ThemeChoice::Light);
        assert_eq!(cx.theme().sizes.row_height, px(24.));
        assert!(cx.reduce_motion());
    });
}

fn origins(fixture: &mut Fixture) -> Vec<gpui::Point<Pixels>> {
    fixture.cx.update(|_, cx| {
        let state = AppState::get(cx);
        let origins = state.windows.iter().map(|w| point(px(w.x), px(w.y)));
        origins.collect()
    })
}

#[gpui::test]
fn another_start_opens_beside_the_last_window(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a"], Settings::default(), State::default(), cx);
    // The person is in Explorer, where they start Bex once more.
    fixture.cx.deactivate_window();
    for count in 2..=20 {
        let opening = fixture
            .cx
            .update(|_, cx| open_launched(LaunchRequest::default(), cx));
        opening.detach();
        fixture.cx.run_until_parked();
        assert_eq!(written(&mut fixture).len(), count);
    }
    let all = origins(&mut fixture);
    for (index, one) in all.iter().enumerate() {
        assert!(!all[..index].contains(one), "{all:?}");
        assert!(one.x + px(1180.) <= px(1920.) && one.y + px(760.) <= px(1080.));
    }
}

#[gpui::test]
fn a_folder_of_another_program_is_a_tab_and_its_file_is_selected_there(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b"], Settings::default(), State::default(), cx);
    // The person is in a browser.
    fixture.cx.deactivate_window();
    let mut open = |file: Option<&str>| {
        let name = file.map(|name| bex_core::NameRef::new(name).to_name());
        fixture.act(|_, _, cx| {
            cx.defer(move |cx| {
                let select = name.is_some();
                let tab = TabRequest::for_location(&place("work"), cx).expect("a kind");
                assert!(open_in_last_window(&[tab.select(name)], select, cx));
            });
        });
        let selected = fixture.current(|tab| tab.selected.clone());
        (fixture.titles(), selected)
    };
    assert_eq!(open(None).0, ["a", "work", "b"]);
    let (titles, selected) = open(Some("x.txt"));
    assert_eq!(titles, ["a", "work", "b"], "in the tab that is there");
    assert_eq!(selected.as_deref(), Some("x.txt"));
    // Another program has opened a folder in between.
    fixture.keys("ctrl-1");
    let mut open = |folder: &'static str| {
        fixture.act(|_, _, cx| {
            cx.defer(move |cx| {
                let tab = TabRequest::for_location(&place(folder), cx).expect("a kind");
                open_in_last_window(&[tab], true, cx);
            });
        });
        (fixture.titles(), fixture.active())
    };
    assert_eq!(
        open("work"),
        (["a", "work", "b"].map(Into::into).to_vec(), 1)
    );
    // No tab shows it any more.
    let (titles, active) = open("other");
    assert_eq!(
        (titles, active),
        (["a", "work", "other", "b"].map(Into::into).to_vec(), 2)
    );
    assert_eq!(all_titles(&mut fixture).len(), 1);
}

#[gpui::test]
fn the_tabs_of_a_closed_window_open_in_another(cx: &mut TestAppContext) {
    let mut fixture = remembering(&["a", "b"], Settings::default(), State::default(), cx);
    let first = fixture.workbench.clone();
    let opening = fixture.cx.update(|_, cx| {
        let tabs = ["c", "d"].map(|name| TabRequest::with_state(KIND, json!(name)));
        let request = WindowRequest {
            tabs: tabs.into(),
            ..WindowRequest::default()
        };
        open_window(request, cx)
    });
    fixture.cx.run_until_parked();
    let other = fixture.cx.foreground_executor().block_on(opening);
    let other: AnyWindowHandle = other.expect("a window").into();
    assert_eq!(all_titles(&mut fixture), [["a", "b"], ["c", "d"]]);
    other
        .update(&mut fixture.cx, |_, window, cx| {
            Workbench::close_window(window, cx);
        })
        .expect("it is open");
    fixture.cx.run_until_parked();
    assert_eq!(all_titles(&mut fixture), [["a", "b"]]);
    fixture.keys("ctrl-shift-t ctrl-shift-t");
    assert_eq!(fixture.titles(), ["a", "b", "c", "d"], "in their order");
    assert!(fixture.workbench == first);
    let state = fixture.cx.update(|_, cx| AppState::get(cx));
    assert!(state.closed_tabs.is_empty());

    // The last window comes back by itself, so its tabs were not closed.
    fixture.act(|_, window, cx| Workbench::close_window(window, cx));
    let state = cx.update(|cx| AppState::get(cx));
    assert!(state.closed_tabs.is_empty());
    assert_eq!(state.windows.len(), 1);
}
