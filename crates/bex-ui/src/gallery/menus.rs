//! Menus and dropdowns. The panels are real menus that stay open; the live part opens them as the app does.

use std::{rc::Rc, time::Duration};

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, RenderOnce, Styled as _, WeakEntity, Window, div, px,
};

use super::{Gallery, prefix, row};
use crate::{
    ActiveTheme as _, Button, Choice, Dropdown, Elevation, ElevationExt as _, IconName, Label,
    LazyEntries, Menu, MenuEntry, MenuItem, MenuItemKind, MenuPlace, ShowAs, ThemeMode, metrics,
};

const THEMES: [&str; 3] = ["Use system setting", "Light", "Dark"];

fn item(id: &'static str, name: &'static str) -> MenuItem {
    MenuItem::new(id, name).on_choose(move |_, _| log::info!("gallery: chose {id}"))
}

/// The menu of a file, as ux-spec.md section 12 has it, with an item in every state.
fn file_menu() -> Vec<MenuEntry> {
    use MenuEntry::Separator;
    let apps: LazyEntries = Rc::new(|_, cx| {
        let looked_up = cx.background_executor().timer(Duration::from_millis(600));
        cx.foreground_executor().spawn(async move {
            looked_up.await;
            vec![
                item("notepad", "Notepad").into(),
                item("word", "Word").into(),
                Separator,
                item("another", "Choose another app").into(),
            ]
        })
    });
    vec![
        MenuEntry::IconRow(vec![
            item("cut", "Cut").icon(IconName::Cut),
            item("copy", "Copy").icon(IconName::Copy),
            item("rename", "Rename").icon(IconName::Rename),
            item("share", "Share").icon(IconName::Share).disabled(true),
            item("delete", "Delete").icon(IconName::Delete),
        ]),
        Separator,
        item("open", "Open").shortcut(Some("Enter")).into(),
        item("quicklook", "Quick Look")
            .shortcut(Some("Space"))
            .into(),
        item("openwith", "Open with")
            .kind(MenuItemKind::LazySubmenu(apps))
            .into(),
        Separator,
        item("compress", "Compress to")
            .icon(IconName::Compress)
            .submenu(vec![
                item("zip", "ZIP file").into(),
                item("7z", "7z file").into(),
                item("tar", "TAR file")
                    .submenu(vec![
                        item("gz", "GZip").into(),
                        item("xz", "XZ").into(),
                        item("zst", "Zstandard").into(),
                    ])
                    .into(),
            ])
            .into(),
        item("copypath", "Copy as path")
            .icon(IconName::Copy)
            .shortcut(Some("Ctrl+Shift+C"))
            .into(),
        item("properties", "Properties")
            .icon(IconName::Info)
            .shortcut(Some("Alt+Enter"))
            .disabled_because("Windows uses this file.")
            .into(),
        Separator,
        item("deleteforever", "Delete permanently")
            .icon(IconName::Delete)
            .shortcut(Some("Shift+Delete"))
            .danger(true)
            .into(),
    ]
}

/// Checks and choices beside icons, which gives the marks a column of their own.
fn view_menu() -> Vec<MenuEntry> {
    let check = |id, name, icon, on| -> MenuEntry {
        item(id, name)
            .icon(icon)
            .kind(MenuItemKind::Check(on))
            .into()
    };
    let radio = |id, name, icon, on| -> MenuEntry {
        item(id, name)
            .icon(icon)
            .kind(MenuItemKind::Radio(on))
            .into()
    };
    vec![
        radio("details", "Details", IconName::View, true),
        radio("tiles", "Tiles", IconName::Tiles, false),
        MenuEntry::Separator,
        check("preview", "Preview", IconName::PaneRight, true),
        check("pane", "Navigation pane", IconName::Folder, false),
    ]
}

/// Without icons: marks take the place of the icon.
fn sort_menu() -> Vec<MenuEntry> {
    let radio = |id, name, on| -> MenuEntry { item(id, name).kind(MenuItemKind::Radio(on)).into() };
    vec![
        radio("name", "Name", true),
        radio("modified", "Date modified", false),
        radio("size", "Size", false),
        MenuEntry::Separator,
        radio("ascending", "Ascending", true),
        radio("descending", "Descending", false),
    ]
}

/// Higher than any window.
fn long_menu() -> Vec<MenuEntry> {
    (1..=400)
        .map(|number| {
            MenuItem::new(format!("folder:{number}"), format!("Folder {number}"))
                .icon(IconName::Folder)
                .into()
        })
        .collect()
}

/// The menus that one half of the gallery shows. The ones that a key opened have the focus ring.
pub(super) fn panels(cx: &mut Context<Gallery>) -> Vec<Entity<Menu>> {
    let still = |name, entries: Vec<MenuEntry>, by_keyboard, cx: &mut Context<Menu>| {
        Menu::new(name, entries, cx)
            .by_keyboard(by_keyboard)
            .still()
    };
    vec![
        cx.new(|cx| still("File", file_menu(), true, cx)),
        cx.new(|cx| still("View", view_menu(), true, cx)),
        cx.new(|cx| still("Sort", sort_menu(), false, cx)),
        cx.new(|cx| {
            let choices = THEMES
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    MenuItem::new(format!("choice:{index}"), *name)
                        .kind(MenuItemKind::Radio(index == 1))
                        .into()
                })
                .collect();
            Menu::new("Theme", choices, cx)
                .choices(Some(2), px(180.))
                .by_keyboard(true)
                .still()
        }),
    ]
}

pub(super) fn show_panels(panels: &[Entity<Menu>]) -> impl IntoElement + use<> {
    let panels = panels.to_vec();
    row().items_start().gap(metrics::SPACE_L).children(
        panels
            .into_iter()
            .map(|menu| Panel(menu).into_any_element()),
    )
}

/// The shadow that the overlay stack draws around an open menu.
#[derive(IntoElement)]
struct Panel(Entity<Menu>);

impl RenderOnce for Panel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .elevation(Elevation::Flyout, &cx.theme())
            .child(self.0)
    }
}

pub(super) fn dropdowns(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    row()
        .children(super::STATES.map(|(state, show_as, disabled)| {
            Dropdown::new(format!("{prefix}.dropdown.{state}"), state, THEMES)
                .current(Some(1))
                .show_as(show_as)
                .disabled(disabled)
        }))
        .child(
            Dropdown::new(format!("{prefix}.dropdown.empty"), "empty", THEMES)
                .placeholder("Choose a theme")
                .show_as(ShowAs::Live),
        )
}

/// Buttons that open menus, a place for the right button, and dropdowns. `stops` lets Tab reach them.
pub(super) fn live(
    choice: usize,
    stops: [FocusHandle; 5],
    gallery: WeakEntity<Gallery>,
    cx: &App,
) -> impl IntoElement {
    let [file, long, theme, many, corner] = stops;
    let colors = cx.theme().colors;
    row()
        .child(opener("file", "Menu", file, file_menu))
        .child(opener("long", "Long menu", long, long_menu))
        .child(
            div()
                .id("gallery.live.rightclick")
                .h(px(32.))
                .px(metrics::SPACE_M)
                .flex()
                .items_center()
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .border_1()
                .border_dashed()
                .border_color(colors.control_strong_stroke_color_default)
                .child(Label::new("Right-click here"))
                .on_mouse_up(MouseButton::Right, |event, window, cx| {
                    let menu = cx.new(|cx| Menu::new("Context menu", file_menu(), cx));
                    Menu::present(menu, MenuPlace::At(event.position), window, cx);
                }),
        )
        .child(
            Dropdown::new("gallery.live.dropdown", "Theme", THEMES)
                .current(Some(choice))
                .track_focus(&theme)
                .on_change(move |to, _, cx| {
                    gallery
                        .update(cx, |gallery, cx| {
                            gallery.drop_choice = to;
                            cx.notify();
                        })
                        .ok();
                }),
        )
        .child(
            Dropdown::new(
                "gallery.live.many",
                "Folder",
                (1..=60).map(|number| {
                    Choice::new(format!("Folder {number}")).disabled(number % 7 == 0)
                }),
            )
            .current(Some(29))
            .width(px(140.))
            .track_focus(&many),
        )
        .child(div().flex_1().flex().justify_end().child(opener(
            "corner",
            "At the edge",
            corner,
            file_menu,
        )))
}

fn opener(
    id: &'static str,
    name: &'static str,
    stop: FocusHandle,
    entries: fn() -> Vec<MenuEntry>,
) -> impl IntoElement {
    Button::new(format!("gallery.live.{id}"), name)
        .track_focus(&stop)
        .on_press(move |press, window, cx| {
            let by_keyboard = press.by_keyboard();
            let menu = cx.new(|cx| Menu::new(name, entries(), cx).by_keyboard(by_keyboard));
            Menu::present(menu, MenuPlace::Below(press.bounds), window, cx);
        })
}
