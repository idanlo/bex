//! Back, Forward, Up, Refresh, the address and the search box.
//!
//! The address shows breadcrumbs. Editing it and typing in the search box need the text field, which is not built yet.
//! What is there for them: [`crate::Address::text`] is what the field starts with, [`crate::NavigateTo::Text`] is where
//! its result goes, `EditAddress` and `FocusSearch` are the actions that open them, and `focus_address` and
//! `focus_search` below are the two places to put them in.

use std::ops::Range;

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Fonts,
    Icon, IconButton, IconName, IconSource, Label, Press, Roving, TypeExt as _, list_text_width,
    metrics,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
    WindowControlArea, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Address, Crumb, MenuEntry, MenuItem, MenuOptions, NavigateTo, Navigation, Placement,
    ShellLayout, TabEvent, TabHandle,
    actions::{
        EditAddress, GoBack, GoForward, GoUp, MoveFirst, MoveLast, MoveLeft, MoveRight, Refresh,
    },
    caption, context, keymap,
    overlay::OpenMenu,
    registry::Registry,
    show_menu,
    workbench::{Workbench, WorkbenchEvent},
};

/// The buttons before the address, in order.
const BUTTONS: [&str; 4] = [
    "toolbar.back",
    "toolbar.forward",
    "toolbar.up",
    "toolbar.refresh",
];
/// Opens the navigation pane in a narrow window.
const NAV_BUTTON: &str = "toolbar.nav";
/// The button that holds the crumbs there is no room for.
const HIDDEN_CRUMBS: &str = "address.hidden";
const RECENT: &str = "address.recent";

/// Padding on both sides of a crumb's name.
const CRUMB_PADDING: Pixels = px(6.);
/// The chevron between two crumbs.
const CHEVRON_WIDTH: Pixels = px(16.);
/// The location's icon and the space around it, plus the padding of the field.
const ADDRESS_HEAD: Pixels = px(34.);
/// The chevron at the end, plus the padding of the field.
const ADDRESS_TAIL: Pixels = px(30.);
/// What stays free beside the caption buttons when this row is the title bar, so that there is something to drag.
const DRAG_WIDTH: Pixels = px(32.);

/// The view.
pub(crate) struct NavigationRow {
    workbench: WeakEntity<Workbench>,
    /// Around the row: the keyboard is "in the address bar" when it is in here.
    pub(crate) focus_handle: FocusHandle,
    toolbar: Roving,
    address: Roving,
    search: FocusHandle,
    menu: OpenMenu,
    /// A crumb's menu that is still being read. Asking for another one drops it.
    loading: Option<Task<()>>,
    /// Where the recent locations button was drawn, for F4.
    recent_bounds: BoundsProbe,
    _subscriptions: [Subscription; 2],
}

/// Which crumbs are drawn. The ones before the range are in a menu at the start.
fn visible_crumbs(widths: &[Pixels], available: Pixels) -> Range<usize> {
    let count = widths.len();
    let total: Pixels = widths.iter().copied().sum();
    if total <= available || count == 0 {
        return 0..count;
    }
    // The menu needs its own room. The last crumb always stays, however long it is: it is where the person is.
    let mut left = available - CHEVRON_WIDTH - CRUMB_PADDING;
    let mut first = count;
    for (index, width) in widths.iter().enumerate().rev() {
        left -= *width;
        if left < Pixels::ZERO && first < count {
            break;
        }
        first = index;
    }
    first..count
}

impl NavigationRow {
    pub(crate) fn new(
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workbench: workbench.downgrade(),
            focus_handle: cx.focus_handle(),
            toolbar: Roving::new(),
            address: Roving::new(),
            search: cx.focus_handle().tab_index(0).tab_stop(true),
            menu: OpenMenu::new(|row: &mut Self| &mut row.menu, window, cx),
            loading: None,
            recent_bounds: BoundsProbe::new(),
            _subscriptions: [
                cx.subscribe(workbench, |row, _, event, cx| match event {
                    WorkbenchEvent::ActiveTabChanged => {
                        row.loading = None;
                        cx.notify();
                    }
                    // The icon before the address is the tab's.
                    WorkbenchEvent::ActiveTabUpdated(TabEvent::Location | TabEvent::Title) => {
                        cx.notify();
                    }
                    _ => {}
                }),
                cx.observe_global::<ShellLayout>(|_, cx| cx.notify()),
            ],
        }
    }

    /// Puts the keyboard on the current folder's crumb. The edit mode will take this place.
    pub(crate) fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = self
            .tab(cx)
            .and_then(|tab| tab.address(cx))
            .map_or(0, |address| address.crumbs.len().saturating_sub(1));
        self.address.set_current(&crumb_id(last));
        if !self.address.focus(window, cx) {
            self.toolbar.focus(window, cx);
        }
        cx.notify();
    }

    /// Puts the keyboard on the search box.
    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search, cx);
        cx.notify();
    }

    fn tab(&self, cx: &App) -> Option<Box<dyn TabHandle>> {
        let workbench = self.workbench.upgrade()?;
        workbench.read(cx).active_tab().map(TabHandle::boxed_clone)
    }

    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App) {
        self.workbench
            .update(cx, |workbench, cx| workbench.navigate(to, window, cx))
            .ok();
    }

    /// F4 and the chevron at the end of the address.
    pub(crate) fn show_recent_locations(
        &mut self,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workbench) = self.workbench.upgrade() else {
            return;
        };
        let scope = workbench.read(cx).command_scope();
        let mut entries = Registry::get(cx)
            .recent_locations
            .clone()
            .map(|entries| entries(&scope, cx))
            .unwrap_or_default();
        if entries.is_empty() {
            entries.push(
                MenuItem::new("norecent", "No recent locations")
                    .disabled(true)
                    .into(),
            );
        }
        let menu = show_menu(
            entries,
            MenuOptions {
                name: "Recent locations".into(),
                placement: Placement::Below(self.recent_bounds.bounds()),
                by_keyboard,
            },
            window,
            cx,
        );
        self.menu.set(RECENT, menu);
        cx.notify();
    }

    /// The folders inside a crumb. The tab reads them, so the menu can open a little later.
    fn open_crumb_menu(
        &mut self,
        index: usize,
        press: &Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab(cx) else {
            return;
        };
        let name: SharedString = tab
            .address(cx)
            .and_then(|address| Some(address.crumbs.get(index)?.name.clone()))
            .unwrap_or_default();
        let entries = tab.crumb_menu(index, window, cx);
        let (bounds, by_keyboard) = (press.bounds, press.by_keyboard());
        self.loading = Some(cx.spawn_in(window, async move |row, cx| {
            let entries = entries.await;
            row.update_in(cx, |row, window, cx| {
                let menu = show_menu(
                    entries,
                    MenuOptions {
                        name: format!("Folders in {name}").into(),
                        placement: Placement::Below(bounds),
                        by_keyboard,
                    },
                    window,
                    cx,
                );
                row.menu.set(format!("{}.menu", crumb_id(index)), menu);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The menu of the crumbs that had no room: the nearest one first, as in File Explorer.
    fn open_hidden_crumbs(
        &mut self,
        crumbs: &[Crumb],
        press: &Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries: Vec<MenuEntry> = crumbs
            .iter()
            .enumerate()
            .rev()
            .map(|(index, crumb)| {
                let workbench = self.workbench.clone();
                MenuItem::new(format!("crumb:{index}"), crumb.name.clone())
                    .icon(IconName::Folder)
                    .on_choose(move |window, cx| {
                        workbench
                            .update(cx, |workbench, cx| {
                                let to = NavigateTo::Crumb {
                                    index,
                                    new_tab: false,
                                };
                                workbench.navigate(to, window, cx);
                            })
                            .ok();
                    })
                    .into()
            })
            .collect();
        let menu = show_menu(
            entries,
            MenuOptions {
                name: "Hidden folders".into(),
                placement: Placement::Below(press.bounds),
                by_keyboard: press.by_keyboard(),
            },
            window,
            cx,
        );
        self.menu.set(HIDDEN_CRUMBS, menu);
        cx.notify();
    }

    fn render_toolbar(
        &self,
        navigation: Navigation,
        with_nav_button: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button =
            |id: &'static str, icon: IconName, name: &'static str, enabled: bool, command: &str| {
                IconButton::new(id, icon, name)
                    .icon_size(metrics::NAVIGATION_GLYPH_SIZE)
                    .disabled(!enabled)
                    .shortcut(keymap::shortcut(command))
                    .occlude()
                    .when_some(self.toolbar.handle(id), |button, handle| {
                        button.track_focus(&handle)
                    })
            };
        div()
            .control("toolbar", Role::Toolbar, "Navigation")
            .key_context(context::TOOLBAR)
            .on_action(cx.listener(|row, _: &MoveLeft, window, cx| {
                row.toolbar.step(-1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveRight, window, cx| {
                row.toolbar.step(1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveFirst, window, cx| {
                row.toolbar.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveLast, window, cx| {
                row.toolbar.step(isize::MAX, window, cx);
            }))
            .flex()
            .flex_none()
            .gap(metrics::SPACE_XS)
            .when(with_nav_button, |bar| {
                bar.child(
                    button(
                        NAV_BUTTON,
                        IconName::Navigation,
                        "Navigation pane",
                        true,
                        "",
                    )
                    .on_press(cx.listener(|row, _: &Press, window, cx| {
                        row.workbench
                            .update(cx, |workbench, cx| {
                                workbench.toggle_nav_flyout(window, cx);
                            })
                            .ok();
                    })),
                )
            })
            .child(
                button(
                    BUTTONS[0],
                    IconName::Back,
                    "Back",
                    navigation.back,
                    "go.back",
                )
                .on_press(|_, window, cx| Workbench::run(&GoBack, window, cx)),
            )
            .child(
                button(
                    BUTTONS[1],
                    IconName::Forward,
                    "Forward",
                    navigation.forward,
                    "go.forward",
                )
                .on_press(|_, window, cx| Workbench::run(&GoForward, window, cx)),
            )
            .child(
                button(BUTTONS[2], IconName::Up, "Up", navigation.up, "go.up")
                    .on_press(|_, window, cx| Workbench::run(&GoUp, window, cx)),
            )
            .child(
                button(
                    BUTTONS[3],
                    IconName::Refresh,
                    "Refresh",
                    navigation.refresh,
                    "go.refresh",
                )
                .on_press(|_, window, cx| Workbench::run(&Refresh, window, cx)),
            )
    }

    /// A button with text in the address: a folder, or the one that holds the folders without room.
    fn crumb_button(&self, id: &SharedString, name: SharedString, cx: &App) -> Stateful<Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        div()
            .control(id.clone(), Role::Button, name)
            .flex()
            .items_center()
            .h(px(24.))
            .px(CRUMB_PADDING)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| {
                style
                    .bg(colors.subtle_fill_color_tertiary)
                    .text_color(colors.text_fill_color_secondary)
            })
            .when_some(self.address.handle(id), |button, handle| {
                button.track_focus(&handle)
            })
            .focus_ring(&theme)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                // Not a press on the empty part of the bar, which edits the address.
                cx.stop_propagation();
            })
    }

    fn render_crumb(
        &self,
        index: usize,
        crumb: &Crumb,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.crumb_button(&crumb_id(index), crumb.name.clone(), cx)
            // The current folder's name is the only one that may be cut off.
            .map(|button| {
                if is_last {
                    button.min_w_0()
                } else {
                    button.flex_none()
                }
            })
            .on_mouse_down(MouseButton::Middle, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |row, event: &ClickEvent, window, cx| {
                let new_tab = event.modifiers().control;
                row.navigate(NavigateTo::Crumb { index, new_tab }, window, cx);
            }))
            .on_aux_click(cx.listener(move |row, event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    let to = NavigateTo::Crumb {
                        index,
                        new_tab: true,
                    };
                    row.navigate(to, window, cx);
                }
            }))
            .child(Label::new(crumb.name.clone()))
    }

    fn render_chevron(&self, index: usize, name: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("{}.menu", crumb_id(index)));
        let open = self.menu.is(&id);
        IconButton::new(
            id.clone(),
            if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            format!("Folders in {name}"),
        )
        .size(CHEVRON_WIDTH, px(24.))
        .subdued()
        .expanded(open)
        .when_some(self.address.handle(&id), |button, handle| {
            button.track_focus(&handle)
        })
        .on_press(cx.listener(move |row, press: &Press, window, cx| {
            row.open_crumb_menu(index, press, window, cx);
        }))
    }

    /// `shown` are the crumbs there is room for.
    fn render_address(
        &self,
        icon: Option<IconSource>,
        address: Option<Address>,
        shown: Range<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let crumbs = address.map(|address| address.crumbs).unwrap_or_default();
        let hidden: Vec<Crumb> = crumbs[..shown.start].to_vec();
        let count = crumbs.len();
        let mut parts: Vec<AnyElement> = Vec::new();
        for (index, crumb) in crumbs.iter().enumerate().skip(shown.start) {
            let is_last = index + 1 == count;
            parts.push(
                self.render_crumb(index, crumb, is_last, cx)
                    .into_any_element(),
            );
            if crumb.has_menu {
                parts.push(
                    self.render_chevron(index, &crumb.name, cx)
                        .into_any_element(),
                );
            } else if !is_last {
                parts.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(CHEVRON_WIDTH)
                        .text_color(colors.text_fill_color_secondary)
                        .child(Icon::new(IconName::ChevronRight))
                        .into_any_element(),
                );
            }
        }

        div()
            .control("address", Role::Group, "Address bar")
            .key_context(context::ADDRESS_BAR)
            .on_action(cx.listener(|row, _: &MoveLeft, window, cx| {
                row.address.step(-1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveRight, window, cx| {
                row.address.step(1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveFirst, window, cx| {
                row.address.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveLast, window, cx| {
                row.address.step(isize::MAX, window, cx);
            }))
            .occlude()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(metrics::CONTROL_HEIGHT)
            .px(metrics::SPACE_XS)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .bg(colors.control_fill_color_default)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .hover(|style| style.bg(colors.control_fill_color_secondary))
            // The icon and the empty part of the bar start editing.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                Workbench::run(&EditAddress, window, cx);
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(28.))
                    .children(icon.map(|icon| Icon::new(icon).size(metrics::ICON_SIZE))),
            )
            .when(!hidden.is_empty(), |bar| {
                let probe = BoundsProbe::new();
                bar.child(
                    self.crumb_button(&HIDDEN_CRUMBS.into(), "Hidden folders".into(), cx)
                        .flex_none()
                        .text_color(colors.text_fill_color_secondary)
                        .aria_expanded(self.menu.is(HIDDEN_CRUMBS))
                        .when(self.menu.is(HIDDEN_CRUMBS), |button| {
                            button.bg(colors.subtle_fill_color_secondary)
                        })
                        .child("\u{ab}")
                        .probe_bounds(&probe)
                        .on_click(cx.listener(move |row, event: &ClickEvent, window, cx| {
                            let press = Press {
                                event: event.clone(),
                                bounds: probe.bounds(),
                            };
                            row.open_hidden_crumbs(&hidden, &press, window, cx);
                        })),
                )
            })
            .children(parts)
            .child(div().flex_1())
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        IconButton::new(RECENT, IconName::ChevronDown, "Recent locations")
                            .size(px(24.), px(24.))
                            .subdued()
                            .shortcut(keymap::shortcut("address.recent"))
                            .expanded(self.menu.is(RECENT))
                            .when_some(self.address.handle(RECENT), |button, handle| {
                                button.track_focus(&handle)
                            })
                            .on_press(cx.listener(|row, press: &Press, window, cx| {
                                row.show_recent_locations(press.by_keyboard(), window, cx);
                            })),
                    )
                    .child(self.recent_bounds.element()),
            )
    }

    fn render_search(
        &self,
        hint: Option<SharedString>,
        as_box: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let enabled = hint.is_some();
        let hint = hint.unwrap_or_else(|| "Search".into());
        if !as_box {
            return IconButton::new("search", IconName::Search, hint)
                .shortcut(keymap::shortcut("search.focus"))
                .disabled(!enabled)
                .occlude()
                .track_focus(&self.search)
                .on_press(cx.listener(|row, _: &Press, window, cx| row.focus_search(window, cx)))
                .into_any_element();
        }
        div()
            .control("search", Role::SearchInput, hint.clone())
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .w(metrics::SEARCH_WIDTH)
            .h(metrics::CONTROL_HEIGHT)
            .px(px(10.))
            .gap(metrics::SPACE_S)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .bg(colors.control_fill_color_default)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .text_color(if enabled {
                colors.text_fill_color_secondary
            } else {
                colors.text_fill_color_disabled
            })
            .when(!enabled, |field| {
                field
                    .aria_disabled(true)
                    .bg(colors.control_fill_color_disabled)
            })
            .when(enabled, |field| {
                field
                    .hover(|style| style.bg(colors.control_fill_color_secondary))
                    .track_focus(&self.search)
                    .focus_ring(&theme)
                    .cursor_text()
            })
            .child(Icon::new(IconName::Search).size(metrics::ICON_SIZE))
            .child(Label::new(hint))
            .into_any_element()
    }

    /// The width the crumbs can use, worked out from the window. Measuring it after the layout would show the wrong
    /// crumbs for one frame while the window is resized.
    fn crumb_space(
        layout: &ShellLayout,
        with_nav_button: bool,
        search_box: bool,
        window: &Window,
    ) -> Pixels {
        let gap = metrics::SPACE_XS;
        let buttons = if with_nav_button { 5. } else { 4. };
        let search = if search_box {
            metrics::SEARCH_WIDTH
        } else {
            metrics::ICON_BUTTON_SIZE
        };
        let captions = if layout.side_tabs {
            DRAG_WIDTH + caption::width(window)
        } else {
            metrics::SPACE_S
        };
        window.viewport_size().width
            - layout.side_width()
            - metrics::SPACE_S
            - (metrics::ICON_BUTTON_SIZE + gap) * buttons
            - gap
            - search
            - captions
            - ADDRESS_HEAD
            - ADDRESS_TAIL
    }
}

fn crumb_id(index: usize) -> SharedString {
    format!("address.crumb:{index}").into()
}

fn crumb_width(crumb: &Crumb, is_last: bool, fonts: &Fonts, window: &Window) -> Pixels {
    let chevron = if crumb.has_menu || !is_last {
        CHEVRON_WIDTH
    } else {
        Pixels::ZERO
    };
    list_text_width(&crumb.name, fonts, window) + CRUMB_PADDING * 2. + chevron
}

impl Render for NavigationRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let layout = ShellLayout::get(cx);
        let fit = layout.fit(window);
        let with_nav_button = !fit.nav_pane;
        let tab = self.tab(cx);
        let navigation = tab
            .as_ref()
            .map(|tab| tab.navigation(cx))
            .unwrap_or_default();
        let address = tab.as_ref().and_then(|tab| tab.address(cx));
        let icon = tab.as_ref().map(|tab| tab.icon(cx));
        let hint = tab.as_ref().and_then(|tab| tab.search_hint(cx));

        let crumbs = address.as_ref().map_or(&[][..], |address| &address.crumbs);
        let count = crumbs.len();
        let widths: Vec<_> = crumbs
            .iter()
            .enumerate()
            .map(|(index, crumb)| crumb_width(crumb, index + 1 == count, &theme.fonts, window))
            .collect();
        let space = Self::crumb_space(&layout, with_nav_button, fit.search_box, window);
        let shown = visible_crumbs(&widths, space);

        let enabled = [
            navigation.back,
            navigation.forward,
            navigation.up,
            navigation.refresh,
        ];
        let buttons = with_nav_button.then_some(NAV_BUTTON).into_iter().chain(
            BUTTONS
                .into_iter()
                .zip(enabled)
                .filter_map(|(id, enabled)| enabled.then_some(id)),
        );
        self.toolbar.set_items(buttons, window, cx);
        let mut stops: Vec<SharedString> = Vec::new();
        if shown.start > 0 {
            stops.push(HIDDEN_CRUMBS.into());
        }
        for index in shown.clone() {
            stops.push(crumb_id(index));
            if crumbs[index].has_menu {
                stops.push(format!("{}.menu", crumb_id(index)).into());
            }
        }
        stops.push(RECENT.into());
        self.address.set_items(stops, window, cx);

        div()
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .size_full()
            .flex()
            .items_center()
            .px(metrics::SPACE_S)
            .gap(metrics::SPACE_XS)
            .type_list(&theme.fonts)
            .child(self.render_toolbar(navigation, with_nav_button, cx))
            .child(self.render_address(icon, address, shown, cx))
            .child(self.render_search(hint, fit.search_box, cx))
            .when(layout.side_tabs, |row| {
                // With tabs down the side this row is the title bar. Everything in it that takes clicks hides the drag
                // area behind it.
                row.window_control_area(WindowControlArea::Drag)
                    .pr(DRAG_WIDTH + caption::width(window) - metrics::SPACE_XS)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_leave_from_the_start() {
        let widths = [px(80.), px(120.), px(70.), px(60.), px(100.)];
        assert_eq!(visible_crumbs(&widths, px(430.)), 0..5);
        assert_eq!(visible_crumbs(&widths, px(429.)), 1..5);
        assert_eq!(visible_crumbs(&widths, px(300.)), 2..5);
        assert_eq!(visible_crumbs(&widths, px(130.)), 4..5);
        assert_eq!(
            visible_crumbs(&widths, px(10.)),
            4..5,
            "the last one always stays"
        );
        assert_eq!(visible_crumbs(&[], px(10.)), 0..0);
    }
}
