//! The tabs, along the top of the window or down its side.

mod drag;
mod motion;

use std::time::Instant;

use bex_core::Location;
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconButton, IconName, IconSource, Label, Press, Roving, Theme, TooltipExt as _,
    TooltipPlacement, TypeExt as _, metrics,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EntityId, FocusHandle,
    InteractiveElement as _, IntoElement, MouseButton, Orientation, ParentElement as _, Pixels,
    Point, Render, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, WindowControlArea, canvas, div, point,
    prelude::FluentBuilder as _, px,
};

use crate::{
    Command, CommandScope, DropPart, MenuEntry, MenuItem, MenuOptions, OpenIn, Placement,
    ShellLayout, TabPosition,
    actions::{
        MoveFirst, MoveLast, MoveLeft, MoveRight, MoveTabBackward, MoveTabForward, NewTab,
        ReopenTab, ShowContextMenu, ToggleTabsCollapsed,
    },
    caption, context,
    overlay::OpenMenu,
    registry::{Registry, accept_drops},
    show_menu,
    workbench::{Pane, Workbench, WorkbenchEvent},
};

/// `+` and the chevron beside it.
const NEW_BUTTON_WIDTH: Pixels = px(32.);
/// The buttons at both ends of a strip that scrolls.
const SCROLL_BUTTON_WIDTH: Pixels = px(24.);
/// What always stays free beside the tabs, so that a window full of tabs can still be moved.
const MIN_DRAG_WIDTH: Pixels = px(40.);
/// Between two tabs down the side.
const SIDE_GAP: Pixels = px(2.);
/// Of the width of a tab: what is free when a new one may get too wide for a moment. `bex-ease-pop` needs 5%.
const POP_ROOM: f32 = 0.06;

/// Which ends of a strip that scrolls are in view. The button at such an end has nothing to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ScrollEnds {
    pub(crate) start: bool,
    pub(crate) end: bool,
}

impl ScrollEnds {
    fn new(scroll: &ScrollHandle) -> Self {
        // The offset is a multiple of nothing in particular, so it may miss the end by a rounding error.
        let (offset, max) = (-scroll.offset().x, scroll.max_offset().x);
        Self {
            start: offset <= px(1.),
            end: offset >= max - px(1.),
        }
    }
}

/// The view.
pub(crate) struct TabStrip {
    workbench: WeakEntity<Workbench>,
    /// Around the strip: the keyboard is "in the tabs" when it is in here.
    pub(crate) focus_handle: FocusHandle,
    roving: Roving,
    scroll: ScrollHandle,
    /// What the buttons at the ends of the strip were last drawn for.
    pub(crate) scroll_ends: ScrollEnds,
    /// The width tabs had when one was closed with the mouse. It stays until the pointer leaves, so that the next close
    /// button is where the last one was.
    frozen_width: Option<Pixels>,
    /// The room the tabs had when the strip was last drawn. With less of it the current tab can be out of sight.
    drawn_room: (Pixels, Pixels),
    /// Where the tabs were when the arrangement last changed.
    side_tabs: bool,
    /// Where the tab with the keyboard was drawn, for its menu.
    focused_bounds: BoundsProbe,
    menu: OpenMenu,
    drag: Option<drag::TabDrag>,
    slides: Vec<drag::Slide>,
    /// Tabs that come and go.
    motion: motion::TabMotion,
    /// Some were on their way in the last frame, so the places that `scroll` remembers are not where they end up.
    is_moving: bool,
    _subscriptions: [Subscription; 3],
}

/// What is drawn of one tab.
struct TabLook {
    index: usize,
    title: SharedString,
    full_title: SharedString,
    description: SharedString,
    icon: IconSource,
    selected: bool,
    /// It has the keyboard.
    focused: bool,
    entity: EntityId,
    location: Option<Location>,
}

impl TabLook {
    fn id(&self) -> SharedString {
        tab_id(self.index)
    }

    /// The current tab has a close button at any width.
    fn shows_close(&self, width: Option<Pixels>, collapsed: bool) -> bool {
        !collapsed
            && (self.selected || width.is_none_or(|width| width >= metrics::TAB_CLOSE_MIN_WIDTH))
    }
}

/// What an item of a tab's menu does to the window. It gets the place that the tab has by then.
type TabMenuAct = dyn Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>);

/// The automation id of a tab. It counts from 1, like the keys Ctrl+1 to Ctrl+8.
fn tab_id(index: usize) -> SharedString {
    format!("tabs.tab:{}", index + 1).into()
}

/// How the tabs along the top share the width of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TopFit {
    tab: Pixels,
    /// There is no room for all of them, so the strip scrolls and has a button at each end.
    scrolls: bool,
    /// There is enough room left for a new tab to get a little too wide before it settles.
    pops: bool,
}

impl TopFit {
    fn new(window_width: Pixels, captions: Pixels, count: usize, frozen: Option<Pixels>) -> Self {
        let buttons = (NEW_BUTTON_WIDTH + metrics::SPACE_XS) * 2.;
        let available = window_width - metrics::SPACE_S - buttons - MIN_DRAG_WIDTH - captions;
        let share = (available / count.max(1) as f32)
            .floor()
            .clamp(metrics::TAB_MIN_WIDTH, metrics::TAB_MAX_WIDTH);
        let tab = frozen.map_or(share, |frozen| frozen.min(share));
        Self {
            tab,
            scrolls: tab * count as f32 > available,
            pops: tab * (count as f32 + POP_ROOM) <= available,
        }
    }
}

/// How the tabs are laid out in one frame.
struct TabLayout {
    /// Along the top. `None` down the side.
    width: Option<Pixels>,
    collapsed: bool,
    pops: bool,
    now: Instant,
}

impl TabLayout {
    /// The part of its place that a tab takes up while it comes or goes. Nothing of the tab is seen outside of it.
    fn slot(&self, share: motion::Share) -> Div {
        let slot = div().flex_none().overflow_hidden();
        match self.width {
            Some(width) => slot.w(share.of(width)).h(metrics::TAB_HEIGHT),
            None => slot.w_full().h(share.of(metrics::TAB_HEIGHT)),
        }
    }

    /// What is left of a closed tab: only a picture. Without an id nothing can press it or drop on it.
    fn render_going(&self, face: &motion::Face, share: motion::Share, theme: &Theme) -> Div {
        let colors = theme.colors;
        let tab = div()
            .relative()
            .flex()
            .items_center()
            .h(metrics::TAB_HEIGHT)
            .overflow_hidden()
            .opacity(share.opacity())
            .text_color(colors.text_fill_color_secondary)
            .when(face.selected, |tab| {
                tab.bg(colors.layer_on_mica_base_alt_fill_color_default)
            })
            .child(Icon::new(face.icon.clone()).size(metrics::ICON_SIZE))
            .when(self.collapsed, |tab| tab.justify_center())
            .when(!self.collapsed, |tab| {
                tab.pl(px(10.))
                    .pr(metrics::SPACE_XS)
                    .gap(metrics::SPACE_S)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(face.title.clone())),
                    )
            })
            .when(face.shows_close, |tab| {
                tab.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(metrics::SMALL_BUTTON_SIZE)
                        .ml(-metrics::SPACE_S)
                        .child(Icon::new(IconName::Close)),
                )
            });
        let slot = self.slot(share);
        match self.width {
            Some(width) => slot.child(
                tab.w(share.of(width))
                    .top(share.rise())
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS),
            ),
            None => slot.mt(share.of(SIDE_GAP)).child(
                tab.w_full()
                    .left(share.glide())
                    .rounded(metrics::CONTROL_CORNER_RADIUS),
            ),
        }
    }
}

impl TabStrip {
    pub(crate) fn new(
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workbench: workbench.downgrade(),
            focus_handle: cx.focus_handle(),
            roving: Roving::new(),
            scroll: ScrollHandle::new(),
            scroll_ends: ScrollEnds::default(),
            frozen_width: None,
            drawn_room: Default::default(),
            side_tabs: ShellLayout::get(cx).side_tabs,
            focused_bounds: BoundsProbe::new(),
            menu: OpenMenu::new(|strip: &mut Self| &mut strip.menu, window, cx),
            drag: None,
            slides: Vec::new(),
            motion: motion::TabMotion::default(),
            is_moving: false,
            _subscriptions: [
                cx.subscribe(workbench, |strip, workbench, event, cx| match event {
                    WorkbenchEvent::TabsChanged => cx.notify(),
                    WorkbenchEvent::ActiveTabChanged => {
                        let active = workbench.read(cx).active_index();
                        strip.scroll.scroll_to_item(active);
                        cx.notify();
                    }
                    WorkbenchEvent::ActiveTabUpdated(_) => {}
                }),
                // The current tab is quieter while another window is in front.
                cx.observe_window_activation(window, |_, _, cx| cx.notify()),
                cx.observe_global::<ShellLayout>(|strip, cx| {
                    // The strip is drawn anew on the other side and brings the current tab into sight there. Any other
                    // change, such as the width of a pane, leaves it scrolled as it is.
                    let side_tabs = ShellLayout::get(cx).side_tabs;
                    if std::mem::replace(&mut strip.side_tabs, side_tabs) != side_tabs {
                        strip.scroll.set_offset(Point::default());
                    }
                    cx.notify();
                }),
            ],
        }
    }

    /// Puts the keyboard on the current tab.
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workbench) = self.workbench.upgrade() {
            self.roving
                .set_current(&tab_id(workbench.read(cx).active_index()));
        }
        self.roving.focus(window, cx);
        cx.notify();
    }

    /// Brings a tab into sight.
    pub(crate) fn reveal(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroll.scroll_to_item(index);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self) -> Pixels {
        self.scroll.offset().x
    }

    #[cfg(test)]
    pub(crate) fn is_moving(&self) -> bool {
        self.is_moving
    }

    /// How many closed tabs are still drawn.
    #[cfg(test)]
    pub(crate) fn pictures(&self) -> usize {
        self.motion.pictures()
    }

    fn update_workbench(
        &self,
        cx: &mut App,
        update: impl FnOnce(&mut Workbench, &mut Context<Workbench>),
    ) {
        self.workbench.update(cx, update).ok();
    }

    /// The key to show beside a command: the one that works in the tab in front.
    fn keys(&self, command: &str, cx: &App) -> Option<SharedString> {
        let scope = CommandScope {
            tab: Some(
                self.workbench
                    .upgrade()?
                    .read(cx)
                    .active_tab()?
                    .boxed_clone(),
            ),
            ..CommandScope::default()
        };
        Command::find(command, cx)?.shortcut_now(&scope, cx)
    }

    /// The tab that has the keyboard.
    pub(crate) fn focused_tab(&self, window: &Window) -> Option<usize> {
        let id = self.roving.focused_id(window)?;
        let number: usize = id.strip_prefix("tabs.tab:")?.parse().ok()?;
        number.checked_sub(1)
    }

    fn close(&mut self, index: usize, by_mouse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let layout = ShellLayout::get(cx);
        if by_mouse && !layout.side_tabs {
            let count = self
                .workbench
                .upgrade()
                .map_or(0, |workbench| workbench.read(cx).tabs().len());
            self.frozen_width = Some(self.top_fit(count, window).tab);
        }
        let holds_keyboard = self.focus_handle.contains_focused(window, cx);
        self.update_workbench(cx, |workbench, cx| {
            workbench.close_tab(index, window, cx);
            // The focus ring goes with the press, and then nobody can see that the keyboard is still here.
            if by_mouse && holds_keyboard {
                workbench.focus_pane(Pane::Content, window, cx);
            }
        });
    }

    /// Ctrl+Shift+Left and Right on a tab.
    fn move_focused_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(index), Some(workbench)) = (self.focused_tab(window), self.workbench.upgrade())
        else {
            return;
        };
        let to = index.saturating_add_signed(step);
        if to == index || to >= workbench.read(cx).tabs().len() {
            return;
        }
        workbench.update(cx, |workbench, cx| workbench.move_tab(index, to, cx));
        // The keyboard goes with the tab.
        self.roving.set_current(&tab_id(to));
        self.roving.focus(window, cx);
        self.scroll.scroll_to_item(to);
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.roving.step(delta, window, cx);
        if let Some(index) = self.focused_tab(window) {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn open_new_tab_menu(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let lists = Registry::get(cx).new_tab_entries.clone();
        let entries: Vec<MenuEntry> = lists
            .into_iter()
            .flat_map(|entries| (entries.list)(cx))
            .map(|entry| {
                let (workbench, request) = (self.workbench.clone(), entry.request);
                MenuItem::new(entry.id, entry.name)
                    .icon(entry.icon)
                    .on_choose(move |window, cx| {
                        workbench
                            .update(cx, |workbench, cx| {
                                let request = request.clone();
                                workbench.open_tab(request, TabPosition::End, true, window, cx);
                            })
                            .ok();
                    })
                    .into()
            })
            .collect();
        let menu = show_menu(
            entries,
            MenuOptions {
                name: "New tab options".into(),
                placement: Placement::Below(press.bounds),
                by_keyboard: press.by_keyboard(),
            },
            window,
            cx,
        );
        self.menu.set("tabs.newmenu", menu);
        cx.notify();
    }

    /// Shift+F10 and the Menu key on a tab.
    fn show_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.focused_tab(window) {
            let placement = Placement::Below(self.focused_bounds.bounds());
            self.open_tab_menu(index, placement, true, window, cx);
        }
    }

    /// The menu of a tab.
    fn open_tab_menu(
        &mut self,
        index: usize,
        placement: Placement,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workbench) = self.workbench.upgrade() else {
            return;
        };
        let workbench = workbench.read(cx);
        let Some(tab) = workbench.tabs().nth(index) else {
            return;
        };
        let count = workbench.tabs().len();
        let request = tab.to_request(cx);
        let scope = workbench.command_scope(window, cx);
        // A tab can close or move while the menu is open, so the items name this one by its id.
        let id = tab.entity_id();
        let act = |act: Box<TabMenuAct>| {
            let workbench = self.workbench.clone();
            move |window: &mut Window, cx: &mut App| {
                workbench
                    .update(cx, |workbench, cx| {
                        let index = workbench.tabs().position(|tab| tab.entity_id() == id);
                        if let Some(index) = index {
                            act(workbench, index, window, cx);
                        }
                    })
                    .ok();
            }
        };
        let side = ShellLayout::get(cx).side_tabs;
        let entries: Vec<MenuEntry> = vec![
            MenuItem::new("newtab", "New tab")
                .shortcut(self.keys("tab.new", cx))
                .icon(IconName::Add)
                .on_choose(|window, cx| Workbench::run(&NewTab, window, cx))
                .into(),
            MenuItem::new("duplicatetab", "Duplicate tab")
                .disabled(request.is_none())
                .on_choose(act(Box::new(|workbench, index, window, cx| {
                    workbench.duplicate_tab(index, window, cx);
                })))
                .into(),
            MenuItem::new("openinnewwindow", "Open in new window")
                .icon(IconName::NewWindow)
                .disabled(request.is_none())
                .on_choose(act(Box::new(move |workbench, _, window, cx| {
                    if let Some(request) = request.clone() {
                        workbench.open(request, OpenIn::NewWindow, window, cx);
                    }
                })))
                .into(),
            MenuEntry::Separator,
            MenuItem::new("closetab", "Close tab")
                .shortcut(self.keys("tab.close", cx))
                .icon(IconName::Close)
                .on_choose(act(Box::new(|workbench, index, window, cx| {
                    workbench.close_tab(index, window, cx);
                })))
                .into(),
            MenuItem::new("closeothertabs", "Close other tabs")
                .disabled(count < 2)
                .on_choose(act(Box::new(|workbench, index, window, cx| {
                    close_where(workbench, |other| other != index, window, cx);
                })))
                .into(),
            MenuItem::new(
                "closetabsafter",
                if side {
                    "Close tabs below"
                } else {
                    "Close tabs to the right"
                },
            )
            .disabled(index + 1 >= count)
            .on_choose(act(Box::new(|workbench, index, window, cx| {
                close_where(workbench, |other| other > index, window, cx);
            })))
            .into(),
            MenuEntry::Separator,
            MenuItem::new("reopenclosedtab", "Reopen closed tab")
                .shortcut(self.keys("tab.reopen", cx))
                .icon(IconName::History)
                .disabled(!workbench.has_closed_tabs(cx))
                .on_choose(|window, cx| Workbench::run(&ReopenTab, window, cx))
                .into(),
            MenuEntry::Separator,
        ]
        .into_iter()
        .chain(MenuItem::command("tabs.side", &scope, cx).map(MenuEntry::from))
        .collect();
        show_menu(
            entries,
            MenuOptions {
                name: "Context menu".into(),
                placement,
                by_keyboard,
            },
            window,
            cx,
        );
    }

    fn looks(&self, window: &Window, cx: &App) -> Vec<TabLook> {
        let Some(workbench) = self.workbench.upgrade() else {
            return Vec::new();
        };
        let workbench = workbench.read(cx);
        let titles = workbench.tab_titles(cx);
        let focused = self.focused_tab(window);
        workbench
            .tabs()
            .zip(titles)
            .enumerate()
            .map(|(index, (tab, title))| TabLook {
                index,
                title,
                full_title: tab.full_title(cx),
                description: tab.description(cx),
                icon: tab.icon(cx),
                selected: index == workbench.active_index(),
                focused: focused == Some(index),
                entity: tab.entity_id(),
                location: tab.location(cx),
            })
            .collect()
    }

    fn top_fit(&self, count: usize, window: &Window) -> TopFit {
        TopFit::new(
            window.viewport_size().width,
            caption::width(window),
            count,
            self.frozen_width,
        )
    }

    /// What both layouts share of a tab: identity, colours, clicks. `width` is `None` for a tab down the side.
    fn render_tab(
        &self,
        look: &TabLook,
        width: Option<Pixels>,
        collapsed: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        let index = look.index;
        let id = look.id();
        let selected = look.selected;
        let entity = look.entity;
        let shows_close = look.shows_close(width, collapsed);
        let group = id.clone();

        let tab = div()
            .control(id.clone(), Role::Tab, look.title.clone())
            .aria_selected(selected)
            .aria_description(look.description.clone())
            .aria_position_in_set(index + 1)
            .group(group.clone())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(metrics::TAB_HEIGHT)
            .when(collapsed, |tab| tab.justify_center())
            .when(!collapsed, |tab| {
                tab.pl(px(10.)).pr(metrics::SPACE_XS).gap(metrics::SPACE_S)
            })
            .text_color(if selected && window.is_window_active() {
                colors.text_fill_color_primary
            } else {
                colors.text_fill_color_secondary
            })
            .map(|tab| {
                if selected {
                    tab.bg(colors.layer_on_mica_base_alt_fill_color_default)
                } else {
                    tab.hover(|style| style.bg(colors.layer_on_mica_base_alt_fill_color_secondary))
                }
            })
            .when_some(self.roving.handle(&id), |tab, handle| {
                tab.track_focus(&handle)
            })
            .focus_ring(&theme)
            .when(look.focused, |tab| tab.probe_bounds(&self.focused_bounds))
            .child(Icon::new(look.icon.clone()).size(metrics::ICON_SIZE))
            .when(!collapsed, |tab| {
                tab.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(look.title.clone())),
                )
            })
            .when(shows_close, |tab| {
                tab.child(self.render_close(look, group, cx))
            })
            .tooltip_text(
                id,
                look.full_title.clone(),
                if width.is_some() {
                    TooltipPlacement::Below
                } else {
                    TooltipPlacement::Right
                },
            )
            // Tabs switch when the button goes down, as in every browser and in File Explorer.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |strip, event, window, cx| {
                    window.prevent_default();
                    strip.press_tab(entity, index, event, cx);
                    strip.update_workbench(cx, |workbench, cx| {
                        workbench.activate_tab(index, window, cx);
                    });
                }),
            )
            .on_mouse_down(MouseButton::Middle, |_, window, _| window.prevent_default())
            .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |strip, event: &ClickEvent, window, cx| {
                // The mouse was handled above. This is Enter, Space, or a screen reader.
                if matches!(event, ClickEvent::Keyboard(_)) {
                    let has_keyboard = strip.focused_tab(window) == Some(index);
                    strip.update_workbench(cx, |workbench, cx| {
                        if has_keyboard {
                            workbench.activate_focused_tab(index, window, cx);
                        } else {
                            workbench.activate_tab(index, window, cx);
                        }
                    });
                }
            }))
            .on_aux_click(cx.listener(move |strip, event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    strip.close(index, true, window, cx);
                } else if event.is_right_click() {
                    let placement = Placement::At(event.position());
                    strip.open_tab_menu(index, placement, false, window, cx);
                }
            }));
        accept_drops(
            tab,
            look.location.clone(),
            DropPart::Tab(look.entity),
            &self.workbench,
            cx,
        )
    }

    /// Compares the tabs with those of the last frame, and starts what moves because of it.
    fn follow_tabs(
        &mut self,
        looks: &[TabLook],
        width: Option<Pixels>,
        collapsed: bool,
        now: Instant,
        cx: &App,
    ) {
        let faces = looks.iter().map(|look| motion::Face {
            entity: look.entity,
            title: look.title.clone(),
            icon: look.icon.clone(),
            selected: look.selected,
            shows_close: look.selected && look.shows_close(width, collapsed),
        });
        let faces = faces.collect();
        let current = looks.iter().find(|look| look.selected);
        let arrives = |motion: &motion::TabMotion| {
            current.is_some_and(|current| motion.arrives(current.entity))
        };
        let was_arriving = arrives(&self.motion);
        self.motion.follow(faces, self.animates(cx), now);
        // Its place grows, so it is brought into sight in each of these frames, and in the one where it is complete.
        if let Some(current) = current
            && (was_arriving || arrives(&self.motion))
        {
            self.scroll.scroll_to_item(current.index);
        }
    }

    /// Whether tabs that come and go are seen doing it. While one is held they aren't: it is measured against the others.
    fn animates(&self, cx: &App) -> bool {
        !cx.reduce_motion() && !self.drag.as_ref().is_some_and(drag::TabDrag::is_held)
    }

    /// Puts a tab into its place, with what is left of the closed ones beside it.
    ///
    /// All of it is one child of the strip, because the strip finds a tab by its number among the children.
    fn settle_tab(
        &self,
        tab: Stateful<Div>,
        look: &TabLook,
        count: usize,
        layout: &TabLayout,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let now = layout.now;
        let share = self.motion.arriving(look.entity, now);
        let share = share.map(|share| {
            if layout.pops {
                share
            } else {
                share.at_most_all()
            }
        });
        let tab = match (share, layout.width) {
            (Some(share), Some(width)) => tab.w(share.of(width)).top(share.rise()),
            (Some(share), None) => tab.left(share.glide()),
            (None, _) => tab,
        };
        let tab = tab.when_some(share, |tab, share| {
            tab.overflow_hidden().opacity(share.opacity())
        });
        let mut tab = self.place_tab(tab, look, count, window, cx);
        if let Some(share) = share {
            let slot = layout.slot(share).child(tab);
            tab = match layout.width {
                Some(_) => slot.into_any_element(),
                // The gap before it is there from the first frame.
                None => slot.mt(share.of(SIDE_GAP) - SIDE_GAP).into_any_element(),
            };
        }
        let theme = cx.theme();
        let first = (look.index == 0).then(|| self.motion.going_after(None, now));
        let before: Vec<_> = first
            .into_iter()
            .flatten()
            .map(|(face, share)| layout.render_going(face, share, &theme))
            .map(|slot| slot.into_any_element())
            .collect();
        let after: Vec<_> = self
            .motion
            .going_after(Some(look.entity), now)
            .map(|(face, share)| layout.render_going(face, share, &theme))
            .map(|slot| slot.into_any_element())
            .collect();
        if before.is_empty() && after.is_empty() {
            return tab;
        }
        div()
            .flex_none()
            .flex()
            .when(layout.width.is_none(), |all| all.w_full().flex_col())
            .children(before)
            .child(tab)
            .children(after)
            .into_any_element()
    }

    /// The close button. On other tabs than the current one it appears with the pointer. Until then it is there, only
    /// without colour: accessibility tools can use it at any time.
    fn render_close(
        &self,
        look: &TabLook,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let index = look.index;
        let id = SharedString::from(format!("{}.close", look.id()));
        div()
            .control(id.clone(), Role::Button, format!("Close {}", look.title))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(metrics::SMALL_BUTTON_SIZE)
            // The glyph has 7 px of air in its button. Without the gap too, "Home" fits in the narrowest tab.
            .ml(-metrics::SPACE_S)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .map(|button| {
                if look.selected {
                    button.text_color(colors.text_fill_color_primary)
                } else {
                    button
                        .text_color(gpui::transparent_black())
                        .group_hover(group, |style| {
                            style.text_color(colors.text_fill_color_primary)
                        })
                }
            })
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| style.bg(colors.subtle_fill_color_tertiary))
            .child(Icon::new(IconName::Close))
            .tooltip_text(
                id,
                match self.keys("tab.close", cx) {
                    Some(keys) => format!("Close tab ({keys})"),
                    None => "Close tab".to_owned(),
                },
                TooltipPlacement::Below,
            )
            // Pressing it is not pressing the tab.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |strip, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let by_mouse = !matches!(event, ClickEvent::Keyboard(_));
                strip.close(index, by_mouse, window, cx);
            }))
    }

    fn render_new_buttons(
        &self,
        height: Pixels,
        over_drag_area: bool,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 2] {
        let button = |id: &'static str, icon, name: &'static str| {
            IconButton::new(id, icon, name)
                .size(NEW_BUTTON_WIDTH, height)
                .when(over_drag_area, IconButton::occlude)
                .when_some(self.roving.handle(id), |button, handle| {
                    button.track_focus(&handle)
                })
        };
        [
            button("tabs.new", IconName::Add, "New tab")
                .icon_size(metrics::NEW_TAB_GLYPH_SIZE)
                .shortcut(self.keys("tab.new", cx))
                .on_press(|_, window, cx| Workbench::run(&NewTab, window, cx))
                .into_any_element(),
            button("tabs.newmenu", IconName::ChevronDown, "New tab options")
                .expanded(self.menu.is("tabs.newmenu"))
                .on_press(cx.listener(|strip, press: &Press, window, cx| {
                    strip.open_new_tab_menu(press, window, cx);
                }))
                .into_any_element(),
        ]
    }

    /// Draws the strip once more when this frame moved it to or from an end.
    ///
    /// Bringing a tab into view and measuring the tabs happen while a frame is laid out, which is after the buttons at
    /// the ends were built. Nothing else would draw the strip again until the pointer comes by.
    fn watch_scroll_ends(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (strip, scroll, drawn) = (cx.weak_entity(), self.scroll.clone(), self.scroll_ends);
        canvas(
            move |_, window, cx| {
                if ScrollEnds::new(&scroll) != drawn {
                    window.defer(cx, move |_, cx| {
                        strip.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    fn render_scroll_button(
        &self,
        id: &'static str,
        forward: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let at_end = if forward {
            self.scroll_ends.end
        } else {
            self.scroll_ends.start
        };
        IconButton::new(
            id,
            if forward {
                IconName::ChevronRight
            } else {
                IconName::ChevronLeft
            },
            if forward {
                "Scroll tabs right"
            } else {
                "Scroll tabs left"
            },
        )
        .size(SCROLL_BUTTON_WIDTH, metrics::SMALL_BUTTON_SIZE)
        .disabled(at_end)
        .on_press(cx.listener(move |strip, _: &Press, _, cx| {
            // Two tabs at a time: enough to get somewhere, and the last visible one stays in sight.
            let step = metrics::TAB_MIN_WIDTH * 2. * if forward { -1. } else { 1. };
            let offset = strip.scroll.offset();
            let x = (offset.x + step)
                .max(-strip.scroll.max_offset().x)
                .min(px(0.));
            strip.scroll.set_offset(point(x, offset.y));
            cx.notify();
        }))
    }

    fn render_top(
        &mut self,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let looks = self.looks(window, cx);
        let fit = self.top_fit(looks.len(), window);
        let room = window.viewport_size().width;
        self.follow_tabs(&looks, Some(fit.tab), false, now, cx);
        let width = self.motion.width(fit.tab, room, self.animates(cx), now);
        let layout = TabLayout {
            width: Some(width),
            collapsed: false,
            pops: fit.pops,
            now,
        };
        self.keep_current_in_sight((room, width), &looks);
        self.scroll_ends = ScrollEnds::new(&self.scroll);
        let selected = looks.iter().position(|look| look.selected);
        let tabs: Vec<_> = looks
            .iter()
            .map(|look| {
                // A line between two tabs that are both in the background.
                let divider = look.index > 0
                    && !look.selected
                    && selected.is_none_or(|selected| selected + 1 != look.index);
                let tab = self
                    .render_tab(look, Some(fit.tab), false, window, cx)
                    .w(width)
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS)
                    .when(divider, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(metrics::SPACE_S)
                                .bottom(metrics::SPACE_S)
                                .w(metrics::STROKE_WIDTH)
                                .bg(theme.colors.divider_stroke_color_default),
                        )
                    });
                self.settle_tab(tab, look, looks.len(), &layout, window, cx)
            })
            .collect();
        let new_buttons = self.render_new_buttons(metrics::SMALL_BUTTON_SIZE, false, cx);
        let drag = || div().window_control_area(WindowControlArea::Drag);

        div()
            .size_full()
            .flex()
            .flex_col()
            // The drag areas are beside the tabs and not behind them. Behind them every tab would need `.occlude()`,
            // and then neither the wheel nor the pointer would reach the strip that holds them.
            .child(drag().flex_none().w_full().h(metrics::SPACE_S))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_end()
                    .child(drag().flex_none().h_full().w(metrics::SPACE_S))
                    .child(
                        div()
                            .id("tabs.area")
                            .on_hover(cx.listener(|strip, hovered: &bool, _, cx| {
                                if !hovered && strip.frozen_width.take().is_some() {
                                    cx.notify();
                                }
                            }))
                            .flex()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .gap(metrics::SPACE_XS)
                            .when(fit.scrolls, |area| {
                                area.child(self.render_scroll_button("tabs.scrollleft", false, cx))
                            })
                            .child(
                                div()
                                    .id("tabs.scroll")
                                    .flex()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_x_scroll()
                                    .track_scroll(&self.scroll)
                                    .children(tabs),
                            )
                            .when(fit.scrolls, |area| {
                                area.child(self.watch_scroll_ends(cx))
                                    .child(self.render_scroll_button("tabs.scrollright", true, cx))
                            })
                            .children(new_buttons),
                    )
                    .child(drag().flex_1().h_full().min_w(MIN_DRAG_WIDTH))
                    // The caption buttons are drawn over this by the window.
                    .child(div().flex_none().h_full().w(caption::width(window))),
            )
            .into_any_element()
    }

    /// A window that got smaller can have pushed the current tab out of the strip.
    fn keep_current_in_sight(&mut self, room: (Pixels, Pixels), looks: &[TabLook]) {
        if self.drawn_room != room {
            self.drawn_room = room;
            if let Some(current) = looks.iter().position(|look| look.selected) {
                self.scroll.scroll_to_item(current);
            }
        }
    }

    fn render_side(
        &mut self,
        collapsed: bool,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let looks = self.looks(window, cx);
        let layout = TabLayout {
            width: None,
            collapsed,
            pops: true,
            now,
        };
        self.follow_tabs(&looks, None, collapsed, now, cx);
        self.motion.forget_width();
        self.keep_current_in_sight((window.viewport_size().height, Pixels::ZERO), &looks);
        let tabs: Vec<_> = looks
            .iter()
            .map(|look| {
                let tab = self
                    .render_tab(look, None, collapsed, window, cx)
                    .w_full()
                    .rounded(metrics::CONTROL_CORNER_RADIUS);
                self.settle_tab(tab, look, looks.len(), &layout, window, cx)
            })
            .collect();
        let [new, menu] = self.render_new_buttons(metrics::ICON_BUTTON_SIZE, true, cx);
        let collapse = IconButton::new(
            "tabs.collapse",
            IconName::PaneLeft,
            if collapsed {
                "Expand tabs"
            } else {
                "Collapse tabs"
            },
        )
        .occlude()
        .when_some(self.roving.handle("tabs.collapse"), |button, handle| {
            button.track_focus(&handle)
        })
        .on_press(|_, window, cx| Workbench::run(&ToggleTabsCollapsed, window, cx));

        let head = if collapsed {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics::SPACE_XS)
                .pt(px(6.))
                .pb(metrics::SPACE_XS)
                .child(collapse)
                .child(new)
        } else {
            div()
                .flex()
                .items_center()
                .h(metrics::NAVROW_HEIGHT)
                .px(metrics::SPACE_XS)
                .window_control_area(WindowControlArea::Drag)
                .child(collapse)
                .child(div().flex_1())
                .child(new)
                .child(menu)
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .px(metrics::SPACE_XS)
            .child(head.flex_none().w_full())
            .child(
                div()
                    .id("tabs.scroll")
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(SIDE_GAP)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(tabs),
            )
            // The column is part of the title bar, as in Edge: the window can be moved by what the tabs leave free.
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .into_any_element()
    }
}

/// Closes every tab whose place `closes` picks. Busy ones ask, one after the other.
fn close_where(
    workbench: &mut Workbench,
    closes: impl Fn(usize) -> bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let ids = workbench
        .tabs()
        .enumerate()
        .filter(|(index, _)| closes(*index))
        .map(|(_, tab)| tab.entity_id())
        .collect();
    workbench.close_tabs(ids, window, cx);
}

impl Render for TabStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let layout = ShellLayout::get(cx);
        let (count, active) = self.workbench.upgrade().map_or((0, 0), |workbench| {
            let workbench = workbench.read(cx);
            (workbench.tabs().len(), workbench.active_index())
        });
        let mut stops: Vec<SharedString> = Vec::with_capacity(count + 3);
        if layout.side_tabs {
            stops.push("tabs.collapse".into());
            stops.push("tabs.new".into());
            if !layout.tabs_collapsed {
                stops.push("tabs.newmenu".into());
            }
        }
        stops.extend((0..count).map(tab_id));
        if !layout.side_tabs {
            stops.push("tabs.new".into());
            stops.push("tabs.newmenu".into());
        }
        self.roving.set_items(stops, window, cx);
        // The Tab key lands on the current tab, wherever the keyboard was in the strip the last time.
        self.roving.rest_on(&tab_id(active), window);

        // One reading for all of it. If the motion ended between two, this frame would show it unfinished and be the last.
        let now = cx.background_executor().now();
        let strip = if layout.side_tabs {
            self.render_side(layout.tabs_collapsed, now, window, cx)
        } else {
            self.render_top(now, window, cx)
        };
        self.is_moving = self.motion.is_moving(now);
        if self.is_moving {
            window.request_animation_frame();
        }
        div()
            .control("tabs", Role::TabList, "Tabs")
            .aria_orientation(if layout.side_tabs {
                Orientation::Vertical
            } else {
                Orientation::Horizontal
            })
            // Windows reads the size of a set from what holds it, not from its members.
            .aria_size_of_set(count)
            .key_context(context::TAB_STRIP)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_action(cx.listener(|strip, _: &MoveLeft, window, cx| strip.step(-1, window, cx)))
            .on_action(cx.listener(|strip, _: &MoveRight, window, cx| strip.step(1, window, cx)))
            .on_action(cx.listener(|strip, _: &MoveFirst, window, cx| {
                strip.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|strip, _: &MoveLast, window, cx| {
                strip.step(isize::MAX, window, cx);
            }))
            .on_action(cx.listener(Self::show_context_menu))
            .on_action(cx.listener(|strip, _: &MoveTabBackward, window, cx| {
                strip.move_focused_tab(-1, window, cx);
            }))
            .on_action(cx.listener(|strip, _: &MoveTabForward, window, cx| {
                strip.move_focused_tab(1, window, cx);
            }))
            .size_full()
            .type_list(&theme.fonts)
            .child(strip)
            .child(self.track_drag(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_share_the_width_and_then_scroll() {
        let captions = px(138.);
        let fit = |width, count| TopFit::new(px(width), captions, count, None);
        assert_eq!(
            fit(1440., 5),
            TopFit {
                tab: px(208.),
                scrolls: false,
                pops: true
            }
        );
        // 1440 - 8 - 72 - 40 - 138 = 1182 for the tabs.
        assert_eq!(fit(1440., 8).tab, px(147.));
        assert!(!fit(1440., 11).scrolls);
        assert_eq!(
            fit(1440., 12),
            TopFit {
                tab: px(100.),
                scrolls: true,
                pops: false
            }
        );
    }

    #[test]
    fn widths_stay_after_a_close_with_the_mouse() {
        let before = TopFit::new(px(1440.), px(138.), 8, None).tab;
        let after = TopFit::new(px(1440.), px(138.), 7, Some(before));
        assert_eq!(after.tab, before);
        // A new tab while the pointer is still there must fit all the same.
        assert!(TopFit::new(px(1440.), px(138.), 9, Some(before)).tab < before);
    }
}
