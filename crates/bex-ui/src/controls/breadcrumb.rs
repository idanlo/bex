//! Where the person is, as one button for each folder on the way.

use std::{cell::OnceCell, ops::Range};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Point, Render, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, container_query, div, prelude::FluentBuilder as _, px,
};

use super::{IconButton, Label, Press};
use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Fonts,
    Icon, IconName, Roving, TypeExt as _, list_text_width, metrics,
};

/// Height of a crumb and of the chevrons. Smaller than the bar, so that there is something to click around them.
const CRUMB_HEIGHT: Pixels = px(24.);
/// Space beside the name of a crumb.
const CRUMB_PADDING: Pixels = px(6.);
/// Room for the chevron behind a crumb.
const CHEVRON_WIDTH: Pixels = px(16.);

/// One folder on the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breadcrumb {
    /// What the button says.
    pub name: SharedString,
    /// The chevron behind it opens a menu of the folders inside.
    pub has_menu: bool,
}

impl Breadcrumb {
    /// A folder whose chevron opens a menu.
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self {
            name: name.into(),
            has_menu: true,
        }
    }

    /// Leaves the menu out, for a place that has no folders inside. The chevron is then only a separator.
    pub fn without_menu(mut self) -> Self {
        self.has_menu = false;
        self
    }
}

/// What a [`BreadcrumbBar`] asks its owner to do. Subscribe with `cx.subscribe_in`.
#[derive(Clone, Debug)]
pub enum BreadcrumbEvent {
    /// Go to this folder. With Ctrl or the middle button: in a new tab.
    Open {
        /// Its place, counted from 0.
        index: usize,
        /// How it was pressed.
        event: ClickEvent,
    },
    /// Open the menu of the folders inside this one, under `press.bounds`. Call [`BreadcrumbBar::set_open_menu`] when
    /// it opens and when it closes.
    Menu {
        /// The folder.
        index: usize,
        /// Where the menu opens, and whether the keyboard asked for it.
        press: Press,
    },
    /// Open a menu of the first `count` folders, for which there is no room. The nearest one comes first.
    Hidden {
        /// How many there are.
        count: usize,
        /// Where the menu opens, and whether the keyboard asked for it.
        press: Press,
    },
    /// The empty part of the bar was pressed: put a text field in its place.
    Edit,
    /// Open the context menu.
    ContextMenu {
        /// The folder, or `None` for the whole path.
        index: Option<usize>,
        /// Where, in the window.
        position: Point<Pixels>,
        /// The Menu key opened it.
        by_keyboard: bool,
    },
}

/// Which menu of a [`BreadcrumbBar`] is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreadcrumbMenu {
    /// The folders inside this one.
    Inside(usize),
    /// The folders without room.
    Hidden,
}

/// The way to a folder: "This PC > Local Disk (C:) > Users".
///
/// It is an entity that keeps the crumbs and which one the keyboard is on. It draws no frame and opens no menu: its
/// owner does both, with [`BreadcrumbEvent`] saying what and where. When there is no room for all of it, folders leave
/// from the start into a `«` button, and the last one stays.
///
/// For the keyboard it is one stop. The arrows, Home and End move inside it, Enter goes there, and Down opens the menu
/// of a folder.
pub struct BreadcrumbBar {
    id: SharedString,
    crumbs: Vec<Breadcrumb>,
    roving: Roving,
    open_menu: Option<BreadcrumbMenu>,
    /// The crumb with the keyboard, for the menus it opens.
    current: BoundsProbe,
    /// Around the bar. It takes the keyboard as long as there are no crumbs on the screen, and hands it on to them.
    around: OnceCell<FocusHandle>,
}

impl EventEmitter<BreadcrumbEvent> for BreadcrumbBar {}

/// What the keyboard can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Hidden,
    Crumb(usize),
    Chevron(usize),
}

impl BreadcrumbBar {
    /// An empty bar. The crumbs are called `<id>.crumb:0` and on, their chevrons `<id>.crumb:0.menu`, and the button in
    /// front `<id>.hidden`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            crumbs: Vec::new(),
            roving: Roving::new(),
            open_menu: None,
            current: BoundsProbe::new(),
            around: OnceCell::new(),
        }
    }

    fn around(&self, cx: &App) -> &FocusHandle {
        self.around.get_or_init(|| cx.focus_handle())
    }

    /// The folders from the outermost to the one the person is in.
    pub fn set_crumbs(&mut self, crumbs: Vec<Breadcrumb>, cx: &mut Context<Self>) {
        if self.crumbs == crumbs {
            return;
        }
        self.crumbs = crumbs;
        self.open_menu = None;
        cx.notify();
    }

    /// The folders, as they were set.
    pub fn crumbs(&self) -> &[Breadcrumb] {
        &self.crumbs
    }

    /// Shows which button has its menu open.
    pub fn set_open_menu(&mut self, menu: Option<BreadcrumbMenu>, cx: &mut Context<Self>) {
        if self.open_menu != menu {
            self.open_menu = menu;
            cx.notify();
        }
    }

    /// Moves the keyboard inside the bar, for an owner that binds the arrows to actions.
    pub fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.roving.step(delta, window, cx);
        cx.notify();
    }

    fn part_id(&self, part: Part) -> SharedString {
        match part {
            Part::Hidden => format!("{}.hidden", self.id),
            Part::Crumb(index) => format!("{}.crumb:{index}", self.id),
            Part::Chevron(index) => format!("{}.crumb:{index}.menu", self.id),
        }
        .into()
    }

    /// The part with the keyboard.
    fn focused_part(&self, window: &Window) -> Option<Part> {
        let id = self.roving.focused_id(window)?;
        std::iter::once(Part::Hidden)
            .chain(
                (0..self.crumbs.len()).flat_map(|index| [Part::Crumb(index), Part::Chevron(index)]),
            )
            .find(|part| self.part_id(*part) == id)
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(part) = self.focused_part(window) else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        match key {
            "f10" if modifiers.shift => {}
            "down" if modifiers.alt => {}
            _ if modifiers.modified() => return,
            _ => {}
        }
        match key {
            "left" => self.roving.step(-1, window, cx),
            "right" => self.roving.step(1, window, cx),
            "home" => self.roving.step(isize::MIN, window, cx),
            "end" => self.roving.step(isize::MAX, window, cx),
            "down" => match part {
                Part::Crumb(index) | Part::Chevron(index) if self.crumbs[index].has_menu => {
                    let press = Press {
                        event: ClickEvent::default(),
                        bounds: self.current.bounds(),
                    };
                    cx.emit(BreadcrumbEvent::Menu { index, press });
                }
                _ => return,
            },
            "menu" | "f10" => {
                let bounds = self.current.bounds();
                cx.emit(BreadcrumbEvent::ContextMenu {
                    index: match part {
                        Part::Crumb(index) => Some(index),
                        _ => None,
                    },
                    position: bounds.bottom_left(),
                    by_keyboard: true,
                });
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A button with a text: a folder, or the one for the folders without room.
    fn button(&self, part: Part, name: SharedString, cx: &App) -> Stateful<Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        let id = self.part_id(part);
        let is_current = self.roving.current() == Some(&id);
        div()
            .control(id.clone(), Role::Button, name)
            .flex()
            .items_center()
            .h(CRUMB_HEIGHT)
            .px(CRUMB_PADDING)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| {
                style
                    .bg(colors.subtle_fill_color_tertiary)
                    .text_color(colors.text_fill_color_secondary)
            })
            .when_some(self.roving.handle(&id), |button, handle| {
                button.track_focus(&handle)
            })
            .focus_ring(&theme)
            .when(is_current, |button| button.probe_bounds(&self.current))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                // Not a press on the empty part of the bar.
                cx.stop_propagation();
            })
    }

    fn crumb(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let name = self.crumbs[index].name.clone();
        let is_last = index + 1 == self.crumbs.len();
        self.button(Part::Crumb(index), name.clone(), cx)
            // Only the name of the last one may be cut off.
            .map(|button| {
                if is_last {
                    button.min_w_0()
                } else {
                    button.flex_none()
                }
            })
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                cx.emit(BreadcrumbEvent::Open {
                    index,
                    event: event.clone(),
                });
            }))
            .on_aux_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                // The bar around it has a menu of its own.
                cx.stop_propagation();
                cx.emit(if event.is_right_click() {
                    BreadcrumbEvent::ContextMenu {
                        index: Some(index),
                        position: event.position(),
                        by_keyboard: false,
                    }
                } else {
                    BreadcrumbEvent::Open {
                        index,
                        event: event.clone(),
                    }
                });
            }))
            .child(Label::new(name))
            .into_any_element()
    }

    fn chevron(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = cx.theme().colors;
        let crumb = &self.crumbs[index];
        if !crumb.has_menu {
            return (index + 1 < self.crumbs.len()).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(CHEVRON_WIDTH)
                    .text_color(colors.text_fill_color_secondary)
                    .child(Icon::new(IconName::ChevronRight))
                    .into_any_element()
            });
        }
        let id = self.part_id(Part::Chevron(index));
        let open = self.open_menu == Some(BreadcrumbMenu::Inside(index));
        let icon = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let button = IconButton::new(id.clone(), icon, format!("Folders in {}", crumb.name))
            .size(CHEVRON_WIDTH, CRUMB_HEIGHT)
            .subdued()
            .expanded(open)
            .when_some(self.roving.handle(&id), |button, handle| {
                button.track_focus(&handle)
            })
            .on_press(cx.listener(move |_, press: &Press, _, cx| {
                cx.emit(BreadcrumbEvent::Menu {
                    index,
                    press: press.clone(),
                });
            }));
        let is_current = self.roving.current() == Some(&id);
        Some(
            div()
                .flex_none()
                .relative()
                .when(is_current, |place| place.probe_bounds(&self.current))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(button)
                .into_any_element(),
        )
    }

    fn content(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let widths: Vec<_> = (0..self.crumbs.len())
            .map(|index| self.crumb_width(index, &theme.fonts, window))
            .collect();
        let shown = fitting(&widths, width);
        let mut parts = Vec::new();
        if shown.start > 0 {
            parts.push(Part::Hidden);
        }
        for index in shown.clone() {
            parts.push(Part::Crumb(index));
            if self.crumbs[index].has_menu {
                parts.push(Part::Chevron(index));
            }
        }
        let ids: Vec<_> = parts.into_iter().map(|part| self.part_id(part)).collect();
        self.roving.set_items(ids, window, cx);
        // Each visit with the keyboard starts at the folder that is open.
        if let Some(last) = self.crumbs.len().checked_sub(1) {
            self.roving
                .rest_on(&self.part_id(Part::Crumb(last)), window);
            if self.around(cx).is_focused(window) {
                let this = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| this.roving.focus(window, cx))
                        .ok();
                });
            }
        }

        let hidden = shown.start;
        let hidden_open = self.open_menu == Some(BreadcrumbMenu::Hidden);
        let probe = BoundsProbe::new();
        div()
            .flex()
            .items_center()
            .size_full()
            .when(hidden > 0, |bar| {
                bar.child(
                    self.button(Part::Hidden, "Hidden folders".into(), cx)
                        .flex_none()
                        .text_color(colors.text_fill_color_secondary)
                        .aria_expanded(hidden_open)
                        .when(hidden_open, |button| {
                            button.bg(colors.subtle_fill_color_secondary)
                        })
                        .child("\u{ab}")
                        .probe_bounds(&probe)
                        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                            let press = Press {
                                event: event.clone(),
                                bounds: probe.bounds(),
                            };
                            cx.emit(BreadcrumbEvent::Hidden {
                                count: hidden,
                                press,
                            });
                        })),
                )
            })
            .children(shown.flat_map(|index| {
                let crumb = self.crumb(index, cx);
                std::iter::once(crumb)
                    .chain(self.chevron(index, cx))
                    .collect::<Vec<_>>()
            }))
            .into_any_element()
    }

    fn crumb_width(&self, index: usize, fonts: &Fonts, window: &Window) -> Pixels {
        let crumb = &self.crumbs[index];
        let chevron = if crumb.has_menu || index + 1 < self.crumbs.len() {
            CHEVRON_WIDTH
        } else {
            px(0.)
        };
        list_text_width(&crumb.name, fonts, window) + CRUMB_PADDING * 2. + chevron
    }
}

/// Which crumbs there is room for. The ones before the range are behind the `«` button.
fn fitting(widths: &[Pixels], available: Pixels) -> Range<usize> {
    let count = widths.len();
    let total: Pixels = widths.iter().copied().sum();
    if total <= available || count == 0 {
        return 0..count;
    }
    // The button needs room too. The last crumb always stays, however long it is: it is where the person is.
    let mut left = available - CHEVRON_WIDTH - CRUMB_PADDING;
    let mut first = count;
    for (index, width) in widths.iter().enumerate().rev() {
        left -= *width;
        if left < px(0.) && first < count {
            break;
        }
        first = index;
    }
    first..count
}

impl Focusable for BreadcrumbBar {
    /// The part the keyboard was on last: at first the folder the person is in.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.roving
            .current()
            .and_then(|current| self.roving.handle(current))
            .unwrap_or_else(|| self.around(cx).clone())
    }
}

impl Render for BreadcrumbBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let this = cx.weak_entity();
        div()
            .control(self.id.clone(), Role::Group, "Address")
            .track_focus(self.around(cx))
            .flex()
            .items_center()
            .size_full()
            .min_w_0()
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_primary)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, window, cx| {
                    window.prevent_default();
                    cx.emit(BreadcrumbEvent::Edit);
                }),
            )
            .on_aux_click(cx.listener(|_, event: &ClickEvent, _, cx| {
                if event.is_right_click() {
                    cx.emit(BreadcrumbEvent::ContextMenu {
                        index: None,
                        position: event.position(),
                        by_keyboard: false,
                    });
                }
            }))
            .child(container_query(move |size, window, cx| {
                this.update(cx, |this, cx| this.content(size.width, window, cx))
                    .unwrap_or_else(|_| gpui::Empty.into_any_element())
            }))
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::{Theme, ThemeChoice};

    #[test]
    fn crumbs_leave_from_the_start() {
        let widths = [px(80.), px(100.), px(60.), px(50.), px(140.)];
        assert_eq!(fitting(&widths, px(430.)), 0..5);
        assert_eq!(fitting(&widths, px(429.)), 1..5);
        assert_eq!(fitting(&widths, px(220.)), 3..5);
        assert_eq!(fitting(&widths, px(10.)), 4..5, "the last one stays");
        assert_eq!(fitting(&[], px(10.)), 0..0);
    }

    struct Host {
        bar: Entity<BreadcrumbBar>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().h(px(32.)).w_full().child(self.bar.clone())
        }
    }

    #[gpui::test]
    fn it_can_have_the_keyboard_before_it_is_drawn(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|window, cx| {
            let bar = cx.new(|cx| {
                let mut bar = BreadcrumbBar::new("path");
                bar.set_crumbs(["This PC", "Users"].map(Breadcrumb::new).to_vec(), cx);
                bar
            });
            let handle = bar.focus_handle(cx);
            window.focus(&handle, cx);
            Host { bar }
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(600.), px(100.)));
        for _ in 0..3 {
            cx.run_until_parked();
            cx.platform_window().simulate_scheduled_frame();
        }
        let on = window.update(&mut cx, |host, window, cx| {
            host.bar.read(cx).roving.focused_id(window)
        });
        assert_eq!(
            on.expect("the window is open").as_deref(),
            Some("path.crumb:1")
        );
    }

    #[gpui::test]
    fn it_says_what_was_pressed(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|_, cx| Host {
            bar: cx.new(|_| BreadcrumbBar::new("path")),
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(600.), px(100.)));
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.platform_window().simulate_scheduled_frame();
            }
            cx.run_until_parked();
        };
        let bar = window
            .read_with(&cx, |host, _| host.bar.clone())
            .expect("the window is open");
        let said = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let said = said.clone();
            cx.subscribe(&bar, move |_, event: &BreadcrumbEvent, _| {
                said.borrow_mut().push(match event {
                    BreadcrumbEvent::Open { index, .. } => format!("open {index}"),
                    BreadcrumbEvent::Menu { index, .. } => format!("menu {index}"),
                    BreadcrumbEvent::Hidden { count, .. } => format!("hidden {count}"),
                    BreadcrumbEvent::Edit => "edit".to_owned(),
                    BreadcrumbEvent::ContextMenu { index, .. } => format!("context {index:?}"),
                });
            })
            .detach();
            bar.update(cx, |bar, cx| {
                let crumbs = ["This PC", "Local Disk (C:)", "Users", "sam"].map(Breadcrumb::new);
                bar.set_crumbs(crumbs.to_vec(), cx);
            });
        });
        settle(&mut cx);
        let none = Modifiers::none();
        let take = || std::mem::take(&mut *said.borrow_mut());
        for (id, expected) in [("path.crumb:1", "open 1"), ("path.crumb:2.menu", "menu 2")] {
            let at = cx.debug_bounds(id).expect("it is on the screen").center();
            cx.simulate_click(at, none);
            assert_eq!(take(), [expected]);
        }
        cx.simulate_click(gpui::point(px(590.), px(16.)), none);
        assert_eq!(take(), ["edit"]);

        cx.update(|window, cx| {
            let handle = bar.focus_handle(cx);
            window.focus(&handle, cx);
        });
        settle(&mut cx);
        // It starts at the folder that is open.
        for key in [
            "enter", "home", "enter", "right", "enter", "right", "down", "menu",
        ] {
            cx.simulate_keystrokes(key);
            settle(&mut cx);
        }
        assert_eq!(
            take(),
            ["open 3", "open 0", "menu 0", "menu 1", "context Some(1)"]
        );

        // Without room the first ones go behind a button, and the last one stays.
        cx.simulate_resize(size(px(130.), px(100.)));
        settle(&mut cx);
        assert!(cx.debug_bounds("path.crumb:0").is_none());
        let hidden = cx.debug_bounds("path.hidden").expect("the button").center();
        cx.simulate_click(hidden, none);
        assert!(cx.debug_bounds("path.crumb:3").is_some());
        let told = take();
        assert!(told[0].starts_with("hidden"), "{told:?}");
    }
}
