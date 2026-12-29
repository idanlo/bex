//! The settings page and the command palette.

use bex_settings::{NewTab, RowHeight, TabPosition, WindowBackground};
use bex_ui::{ActiveTheme as _, SystemLook, Theme};
use gpui::ClipboardItem;

use super::*;

impl Fixture {
    pub(super) fn run(&mut self, id: &'static str) {
        self.cx.update(|window, cx| {
            let command = Command::find(id, cx).expect("a command");
            Workbench::run(command.action(), window, cx);
        });
        self.settle();
    }

    pub(super) fn settings(&mut self) -> std::sync::Arc<bex_settings::Settings> {
        self.cx.update(|_, cx| AppSettings::get(cx))
    }

    /// Another text on a button makes it another width.
    fn width(&mut self, id: &'static str) -> Pixels {
        let bounds = self.cx.debug_bounds(id).expect("it is drawn");
        bounds.size.width
    }

    /// The text on the rows of the palette.
    fn rows(&mut self) -> usize {
        const IDS: [&str; 4] = [
            "palette.row:0",
            "palette.row:1",
            "palette.row:2",
            "palette.row:3",
        ];
        IDS.into_iter().filter(|id| self.shown(id)).count()
    }
}

#[gpui::test]
fn settings_open_once_and_fill_the_window(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    assert!(fixture.shown("nav"));
    fixture.run("settings.open");
    assert_eq!(fixture.titles(), ["a", "Settings", "b"]);
    assert!(fixture.shown("settings.theme"));
    assert!(!fixture.shown("nav"), "the page has its own list there");
    fixture.keys("ctrl-1");
    assert!(fixture.shown("nav"));
    fixture.run("settings.open");
    assert_eq!(fixture.titles(), ["a", "Settings", "b"]);
    assert_eq!(fixture.active(), 1);
}

/// A choice that is cut off can't be told from another one that begins the same.
#[gpui::test]
fn a_box_is_as_wide_as_its_longest_choice(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.update(|_, cx| {
        register_settings_rows(
            SettingsSection::Appearance,
            |_| {
                let row = |id, long| {
                    SettingRow::new(id, "A name")
                        .explanation("A sentence that has to stay readable. ".repeat(4))
                        .choice(["Short", long], 0, |_, _, _| {})
                };
                vec![
                    row("few", "Some more words than usual"),
                    row(
                        "many",
                        "So many words that the box can't be beside them, however wide the window is made",
                    ),
                ]
            },
            cx,
        );
    });
    fixture.run("settings.open");
    let mut at = |id| fixture.cx.debug_bounds(id).expect("a box");
    let (short, height) = (at("settings.background"), at("settings.rowheight"));
    let (few, many) = (at("settings.few"), at("settings.many"));
    assert_eq!(short.left(), height.left(), "short ones line up");
    assert_eq!(short.size.width, px(176.));
    assert_eq!(few.right(), short.right());
    assert!(few.left() < short.left(), "{few:?}");
    assert!(many.size.width > px(400.), "{many:?}");
    assert!(many.left() < few.left() && many.right() <= short.right());
    assert!(many.size.height == few.size.height);

    fixture.cx.simulate_resize(size(px(500.), px(900.)));
    fixture.settle();
    let mut at = |id| fixture.cx.debug_bounds(id).expect("a box");
    let page = at("settings.page");
    for id in ["settings.theme", "settings.few", "settings.many"] {
        let field = at(id);
        assert!(
            field.left() > page.left() && field.right() < page.right(),
            "{id}: {field:?} in {page:?}"
        );
    }
}

/// Nobody sees the clipboard, so the button says that something is there.
#[gpui::test]
fn copying_the_diagnostics_shows(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:about");
    let before = fixture.width("settings.copydiagnostics");
    fixture.click("settings.copydiagnostics");
    let copied = (fixture.cx).update(|_, cx| cx.read_clipboard(gpui::ClipboardKind::Standard));
    let copied = copied.and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.starts_with("Bex "), "{copied}");
    assert_ne!(fixture.width("settings.copydiagnostics"), before);
    // The next time it is about another copy.
    fixture.keys("ctrl-1");
    fixture.run("settings.open");
    assert_eq!(fixture.width("settings.copydiagnostics"), before);
}

/// Such a program makes Bex slower, and only this line tells which PCs have one.
#[gpui::test]
fn the_diagnostics_say_whether_somebody_reads_the_window(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:about");
    let copied = |fixture: &mut Fixture| {
        fixture.click("settings.copydiagnostics");
        let copied = (fixture.cx).update(|_, cx| cx.read_clipboard(gpui::ClipboardKind::Standard));
        copied.and_then(|item| item.text()).unwrap_or_default()
    };
    let before = copied(&mut fixture);
    assert!(
        before.contains("\nAccessibility not asked for\n"),
        "{before}"
    );
    fixture.cx.simulate_accessibility_activation();
    let after = copied(&mut fixture);
    assert!(
        after.contains("\nAccessibility asked for by another program\n"),
        "{after}"
    );
}

/// The program may have asked while another window was in front.
#[gpui::test]
fn the_diagnostics_know_the_other_windows(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:about");
    let mut other = fixture.cx.add_empty_window();
    other.simulate_accessibility_activation();
    other.update(|window, cx| window.draw(cx).clear(cx));
    fixture.click("settings.copydiagnostics");
    let copied = (fixture.cx).update(|_, cx| cx.read_clipboard(gpui::ClipboardKind::Standard));
    let copied = copied.and_then(|item| item.text()).unwrap_or_default();
    assert!(
        copied.contains("Accessibility asked for by another program"),
        "{copied}"
    );
}

#[gpui::test]
fn only_what_is_obeyed_is_on_the_page(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    // The tabs of these tests show no files, terminals or previews.
    for id in [
        "settings.nav:files",
        "settings.nav:preview",
        "settings.nav:s3",
        "settings.nav:terminal",
    ] {
        assert!(!fixture.shown(id), "{id}");
    }
    fixture.cx.update(|_, cx| {
        setting_is_obeyed("confirm_recycle", cx);
        register_settings_rows(
            SettingsSection::S3,
            |_| {
                vec![SettingRow::new("s3:0", "backups").button(
                    "s3.edit:0",
                    "Edit\u{2026}",
                    |_, _| {},
                )]
            },
            cx,
        );
    });
    fixture.settle();
    fixture.click("settings.nav:files");
    assert!(fixture.shown("settings.confirmdelete"));
    assert!(!fixture.shown("settings.extensions"));
    fixture.click("settings.nav:s3");
    assert!(fixture.shown("settings.s3.edit:0"));
}

#[gpui::test]
fn a_setting_applies_at_once(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:tabs");
    fixture.click("settings.tabs.side");
    assert_eq!(fixture.settings().tab_position, TabPosition::Side);
    assert!(fixture.cx.update(|_, cx| ShellLayout::get(cx).side_tabs));

    fixture.click("settings.nav:startup");
    fixture.click("settings.restore");
    assert!(!fixture.settings().reopen_tabs);

    // A list over the box, and the keys of a combo box.
    fixture.click("settings.nav:appearance");
    fixture.click("settings.rowheight");
    fixture.click("menu.choice:1");
    assert_eq!(fixture.settings().row_height, RowHeight::Compact);
    fixture.keys("down");
    assert_eq!(fixture.settings().row_height, RowHeight::Comfortable);
    fixture.keys("down up up");
    assert_eq!(fixture.settings().row_height, RowHeight::Default);
}

/// There is no registry on a Mac, and something else stands in for it.
#[cfg(not(windows))]
#[gpui::test]
fn win_e_is_kept_by_windows(cx: &mut TestAppContext) {
    use bex_platform::win_e::{Opens, opens, turn_off};
    let _key = super::offer::only_one_has_the_key();
    let mut fixture = Fixture::new(&["a"], cx);
    let before = fixture.settings();
    fixture.run("settings.open");
    fixture.click("settings.nav:startup");
    assert!(fixture.shown("settings.wine"));
    fixture.click("settings.wine");
    fixture.settle();
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    // The page follows what was changed behind its back.
    turn_off().unwrap();
    fixture.keys("ctrl-1");
    fixture.run("settings.open");
    fixture.click("settings.wine");
    fixture.settle();
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    fixture.click("settings.wine");
    fixture.settle();
    assert_eq!(opens().unwrap(), Opens::FileExplorer);
    let after = bex_settings::Settings {
        win_e_offer: bex_settings::WinEOffer::Answered,
        ..(*before).clone()
    };
    assert_eq!(*fixture.settings(), after, "only that nobody has to ask");
}

#[cfg(not(windows))]
#[gpui::test]
fn folders_of_other_apps_have_a_switch_of_their_own(cx: &mut TestAppContext) {
    use bex_platform::win_e::{Opens, Switch};
    let _key = super::offer::only_one_has_the_key();
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:startup");
    for opens in [Opens::ThisBex, Opens::FileExplorer] {
        fixture.click("settings.otherapps");
        fixture.settle();
        assert_eq!(Switch::Folders.opens().unwrap(), opens);
        assert_eq!(Switch::WinE.opens().unwrap(), Opens::FileExplorer);
    }
}

#[gpui::test]
fn the_window_is_painted_where_windows_draws_nothing(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let on_mica = |fixture: &mut Fixture| {
        fixture.settle();
        let on_mica = |window: &mut Window, cx: &mut App| {
            Workbench::of(window, cx).is_some_and(|workbench| workbench.read(cx).on_mica())
        };
        fixture.cx.update(on_mica)
    };
    let windows_says = |fixture: &mut Fixture, no_mica| {
        fixture.cx.update(|_, cx| {
            let system = SystemLook {
                no_mica,
                ..cx.theme().system
            };
            Theme::set_system(system, cx);
        });
    };
    assert!(!on_mica(&mut fixture), "Windows has not said anything yet");
    windows_says(&mut fixture, None);
    assert!(on_mica(&mut fixture));

    // The person ends it, whatever Windows says, and lets it come back.
    fixture.run("settings.open");
    fixture.click("settings.background");
    fixture.click("menu.choice:1");
    assert_eq!(
        fixture.settings().window_background,
        WindowBackground::Solid
    );
    assert!(!on_mica(&mut fixture));
    fixture.keys("up");
    assert!(on_mica(&mut fixture));

    // Somebody takes the session over with Remote Desktop.
    windows_says(&mut fixture, Some("this is a remote session"));
    assert!(!on_mica(&mut fixture));
}

#[gpui::test]
fn once_mica_was_taken_every_window_is_painted(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let system = SystemLook {
        no_mica: None,
        ..fixture.cx.update(|_, cx| cx.theme().system)
    };
    fixture.cx.update(|_, cx| Theme::set_system(system, cx));
    let on_mica = |fixture: &mut Fixture| {
        fixture.settle();
        // `settle` draws only the window of the fixture.
        for window in fixture.cx.update(|_, cx| cx.windows()) {
            fixture
                .cx
                .cx
                .update_window(window, |_, window, cx| window.draw(cx).clear(cx))
                .expect("an open window");
        }
        let windows = fixture.cx.update(|_, cx| Workbench::all(cx));
        let on_mica = |window: &Entity<Workbench>| {
            fixture.cx.read_entity(window, |window, _| window.on_mica())
        };
        windows.iter().map(on_mica).collect::<Vec<_>>()
    };
    fixture.run("window.new");
    assert_eq!(on_mica(&mut fixture), [true, true]);

    // Not only the one where it was noticed, and not only those that are open.
    fixture.cx.update(|_, cx| crate::window::mica_was_taken(cx));
    assert_eq!(on_mica(&mut fixture), [false, false]);
    fixture.run("window.new");
    assert_eq!(on_mica(&mut fixture), [false, false, false]);
}

#[gpui::test]
fn a_command_changes_the_page_too(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.update(|_, cx| {
        cx.observe_global::<ShellLayout>(|cx| {
            let side = ShellLayout::get(cx).side_tabs;
            AppSettings::update(cx, |settings| {
                settings.tab_position = if side {
                    TabPosition::Side
                } else {
                    TabPosition::Top
                };
            });
        })
        .detach();
    });
    fixture.run("settings.open");
    fixture.keys("ctrl-shift-,");
    assert_eq!(fixture.settings().tab_position, TabPosition::Side);
}

#[gpui::test]
fn each_section_has_a_page(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.simulate_resize(size(px(1440.), px(400.)));
    fixture.run("settings.open");
    let is_on = |fixture: &mut Fixture, id: &str| {
        assert_eq!(
            fixture.selected("settings.nav:"),
            format!("settings.nav:{id}")
        );
        for (section, other) in [
            ("settings.section:appearance", "appearance"),
            ("settings.section:tabs", "tabs"),
            ("settings.section:startup", "startup"),
            ("settings.section:about", "about"),
        ] {
            assert_eq!(fixture.shown(section), other == id, "{section} on {id}");
        }
    };
    is_on(&mut fixture, "appearance");
    fixture.keys("end pagedown down");
    is_on(&mut fixture, "appearance");
    fixture.click("settings.nav:about");
    is_on(&mut fixture, "about");
    // In the list the arrows change the page, and each one begins at its top.
    fixture.keys("up");
    is_on(&mut fixture, "startup");
    fixture.keys("up");
    is_on(&mut fixture, "tabs");
    // It is still there when somebody comes back.
    fixture.keys("ctrl-1");
    fixture.run("settings.open");
    is_on(&mut fixture, "tabs");
}

#[gpui::test]
fn a_search_finds_settings_of_every_page(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:about");
    fixture.keys("ctrl-f");
    fixture.type_text("tabs");
    for (id, is_found) in [
        ("settings.section:tabs", true),
        ("settings.section:startup", true),
        ("settings.restore", true),
        ("settings.section:appearance", false),
        ("settings.section:about", false),
        // It still leads to every page.
        ("settings.nav:appearance", true),
    ] {
        assert_eq!(fixture.shown(id), is_found, "{id}");
    }
    assert_eq!(fixture.selected("settings.nav:"), "", "none of them alone");
    // Without the search the page is there again.
    fixture.keys("escape");
    assert!(fixture.shown("settings.section:about"));
    assert!(!fixture.shown("settings.section:tabs"));

    // Choosing a page ends the search, in the box too.
    fixture.keys("ctrl-f");
    fixture.type_text("tabs");
    fixture.click("settings.nav:startup");
    assert_eq!(fixture.selected("settings.nav:"), "settings.nav:startup");
    assert!(!fixture.shown("settings.section:tabs"));
    fixture.keys("ctrl-f");
    fixture.type_text("version");
    assert!(!fixture.shown("settings.section:tabs"), "the box was empty");
    fixture.keys("escape");
    assert!(fixture.shown("settings.section:startup"));
}

/// Nothing else leads to the other pages, so the list stays where the navigation pane has no room.
#[gpui::test]
fn a_narrow_window_has_every_page_too(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.simulate_resize(size(px(640.), px(400.)));
    fixture.run("settings.open");
    assert!(fixture.width("settings.nav") < px(60.));
    fixture.click("settings.nav:startup");
    assert!(fixture.shown("settings.restore"));
}

#[gpui::test]
fn new_tabs_can_open_a_folder(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:startup");
    assert!(!fixture.shown("settings.newtabfolder"));
    fixture.click("settings.newtab");
    fixture.click("menu.choice:2");
    assert!(matches!(fixture.settings().new_tab, NewTab::Folder(_)));
    // The line for the folder has the keyboard, and what one types takes the place of the text in it.
    fixture.type_text(r"C:\work\now");
    fixture.keys("enter");
    assert_eq!(
        fixture.settings().new_tab,
        NewTab::Folder(place("work/now").into())
    );
    fixture.keys("ctrl-t");
    assert_eq!(fixture.titles().last().map(String::as_str), Some("now"));
}

#[gpui::test]
fn the_field_for_a_folder_only_looks_for_folders(cx: &mut TestAppContext) {
    let (mut fixture, asked) = with_addresses(&["a"], cx);
    fixture.run("settings.open");
    fixture.click("settings.nav:startup");
    fixture.click("settings.newtab");
    fixture.click("menu.choice:2");
    // "code ." is a program and "test" a kind of tab. In the address bar both would open.
    for text in ["code .", "test"] {
        fixture.click("settings.newtabfolder");
        fixture.keys("ctrl-a");
        fixture.type_text(text);
        fixture.keys("enter");
        fixture.click("settings.nav:about");
        fixture.click("settings.nav:startup");
    }
    fixture.click("settings.newtabfolder");
    fixture.keys("ctrl-a");
    fixture.type_text(r"C:\work");
    fixture.keys("tab");
    assert_eq!(
        fixture.settings().new_tab,
        NewTab::Folder(place("work").into())
    );
    assert!(asked.borrow().is_empty(), "nothing was opened: {asked:?}");
}

#[gpui::test]
fn the_palette_begins_with_something_harmless(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    fixture.keys("ctrl-shift-p enter");
    assert_eq!(fixture.titles(), ["a", "Settings", "b"]);
    fixture.run("tab.close");
    fixture.keys("ctrl-shift-p");
    fixture.type_text("next tab");
    fixture.keys("enter");
    // From now on it is what was used last.
    let before = fixture.active();
    fixture.keys("ctrl-shift-p enter");
    assert_ne!(fixture.active(), before);
}

#[gpui::test]
fn the_search_box_filters_the_settings(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.run("settings.open");
    fixture.keys("ctrl-f");
    fixture.type_text("dark");
    assert!(fixture.shown("settings.theme"));
    assert!(!fixture.shown("settings.animation"));
    assert!(!fixture.shown("settings.section:about"));
    fixture.keys("ctrl-a");
    fixture.type_text("tab");
    assert!(fixture.shown("settings.newtab"));
    assert!(
        !fixture.shown("settings.rowheight"),
        "it is not comfortable"
    );
    fixture.type_text("xyz");
    assert!(fixture.shown("settings.empty"));
    fixture.keys("escape");
    assert!(fixture.shown("settings.animation"));
}

#[gpui::test]
fn the_palette_runs_commands(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    fixture.keys("ctrl-shift-p");
    assert!(fixture.shown("palette"));
    assert_eq!(
        fixture.rows(),
        4,
        "everything there is, while nothing is typed"
    );
    fixture.type_text("rena");
    assert_eq!(fixture.rows(), 1);
    fixture.keys("enter");
    assert!(!fixture.shown("palette"));
    assert_eq!(fixture.current(|tab| tab.renamed), 1, "it ran in the tab");
    let used = fixture
        .cx
        .update(|_, cx| AppState::get(cx))
        .recent_commands
        .clone();
    assert_eq!(used, ["files.rename"]);

    // What is impossible now is not there: nothing is selected.
    fixture.keys("ctrl-shift-p");
    fixture.type_text("delete");
    assert_eq!(fixture.rows(), 0);
    assert!(fixture.shown("palette.empty"));
    fixture.keys("escape");
    assert!(!fixture.shown("palette"));
    fixture.keys("f2");
    assert_eq!(
        fixture.current(|tab| tab.renamed),
        2,
        "the keyboard is back"
    );
}

#[gpui::test]
fn the_palette_goes_to_tabs_and_places(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["reports", "zebra"], cx);
    fixture.cx.update(|_, cx| {
        AppState::update(cx, |state| state.visited(&place("work/quarter")));
    });
    fixture.keys("ctrl-shift-p");
    fixture.type_text("zebr");
    fixture.keys("enter");
    assert_eq!(fixture.active(), 1);

    fixture.keys("ctrl-shift-p");
    fixture.type_text("quar");
    fixture.keys("enter");
    assert_eq!(fixture.titles(), ["reports", "quarter"], "in this tab");

    // A path: the first row goes there.
    fixture.keys("ctrl-shift-p");
    fixture.cx.update(|_, cx| {
        let text = ClipboardItem::new_string(r"C:\users\sam".into());
        cx.write_clipboard(ClipboardKind::Standard, text);
    });
    fixture.keys("ctrl-v");
    assert_eq!(fixture.rows(), 1);
    fixture.keys("enter");
    assert_eq!(fixture.titles().last().map(String::as_str), Some("sam"));
}

#[gpui::test]
fn the_search_box_says_where_and_how_it_goes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    assert!(!fixture.shown("search.scope"), "not while nobody searches");
    fixture.keys("ctrl-f");
    // One chevron, in the room that the field keeps free for it: it must not cover the button that clears the box.
    let scope = fixture.cx.debug_bounds("search.scope").expect("a chevron");
    assert_eq!(scope.size.width, bex_ui::metrics::SMALL_BUTTON_SIZE);
    fixture.type_text("nothing");
    assert!(fixture.shown("search.note"));
    fixture.click("search.scope");
    fixture.click("menu.scope:thispc");
    assert_eq!(fixture.current(|tab| tab.scope), SearchScope::ThisPc);
    assert_eq!(
        fixture.current(|tab| tab.searched.clone()).as_deref(),
        Some("nothing"),
        "the text stays"
    );
    fixture.keys("escape");
    assert!(!fixture.shown("search.note"));
    assert!(
        fixture.shown("search.scope"),
        "a choice that is not the usual one can be seen"
    );
}
