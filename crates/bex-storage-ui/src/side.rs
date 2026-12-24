//! The list beside the map: the largest items, folders or files, and the same information for whoever can't use a map.

use bex_scan::NodeId;
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, IconButton,
    IconName, LIST, Label, Roving, Scrollbar, Shorten, TypeExt as _, focus_ring_shadows, metrics,
};
use bex_workbench::{
    MenuEntry, MenuItem, MenuItemKind, MenuOptions, Placement,
    actions::{
        Activate, MoveDown, MoveFirst, MoveLast, MoveLeft, MoveRight, MoveUp, ShowContextMenu,
    },
    context, show_menu,
};
use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window,
    div, prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{
    board::ListOf,
    map::{FADED, colors_of},
    picture::{Picture, Target},
};

/// Width of the list, height of a row, and the bar in the colour of the category: design-language.md, section 8.
pub const WIDTH: Pixels = px(296.);
/// Above and below the two lines of a row, together.
const ROW_PADDING: Pixels = px(10.);
const MARK: (Pixels, Pixels) = (px(4.), px(28.));
/// The mark below the list that is chosen, as WinUI's SelectorBar has it.
const PILL: (Pixels, Pixels) = (px(16.), px(3.));

/// What a person did in the list.
pub enum SideEvent {
    Select(NodeId),
    Open(NodeId),
    Menu {
        at: Point<Pixels>,
        by_keyboard: bool,
    },
    Show(ListOf),
}

/// What orders the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortBy {
    Size,
    Name,
}

pub struct SideList {
    picture: Entity<Picture>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    list: ListOf,
    choices: Roving,
    sort_button: FocusHandle,
    sort: (SortBy, bool),
    /// Rows of the board in the order they are shown in.
    order: Vec<usize>,
    ordered_for: Option<(usize, SortBy, bool)>,
    selected: Option<Target>,
    probe: BoundsProbe,
}

impl EventEmitter<SideEvent> for SideList {}

impl SideList {
    pub fn new(picture: Entity<Picture>, cx: &mut Context<Self>) -> Self {
        cx.observe(&picture, |this, _, cx| {
            this.follow(cx);
            cx.notify();
        })
        .detach();
        Self {
            picture,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            list: ListOf::default(),
            choices: Roving::new(),
            sort_button: cx.focus_handle().tab_stop(true),
            sort: (SortBy::Size, true),
            order: Vec::new(),
            ordered_for: None,
            selected: None,
            probe: BoundsProbe::new(),
        }
    }

    /// Whether the keyboard is somewhere in the list, or on what is above it.
    pub fn has_focus(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
            || self.choices.contains_focus(window)
            || self.sort_button.is_focused(window)
    }

    /// Where the keyboard is: "lists", "sort" or "rows".
    #[cfg(test)]
    pub fn focused_part(&self, window: &Window) -> Option<&'static str> {
        let parts = [
            ("lists", self.choices.contains_focus(window)),
            ("sort", self.sort_button.is_focused(window)),
            ("rows", self.focus.is_focused(window)),
        ];
        parts
            .into_iter()
            .find_map(|(name, here)| here.then_some(name))
    }

    /// Orders the rows of a new board, and scrolls to what was selected on the map.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let picture = self.picture.read(cx);
        let made_for = Some((picture.version(), self.sort.0, self.sort.1));
        if self.ordered_for != made_for {
            self.ordered_for = made_for;
            let rows = picture.board().map(|board| &board.rows[..]).unwrap_or(&[]);
            self.order = (0..rows.len()).collect();
            match self.sort.0 {
                // The board has the largest first already.
                SortBy::Size if self.sort.1 => {}
                SortBy::Size => self.order.reverse(),
                SortBy::Name => {
                    self.order.sort_by(|a, b| rows[*a].key.cmp(&rows[*b].key));
                    if self.sort.1 {
                        self.order.reverse();
                    }
                }
            }
        }
        if self.selected != picture.selected {
            self.selected = picture.selected;
            if let Some(row) = self.selected_row(cx) {
                self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    fn node_of(&self, row: usize, cx: &Context<Self>) -> Option<NodeId> {
        let board = self.picture.read(cx).board()?;
        Some(board.rows.get(*self.order.get(row)?)?.node)
    }

    fn selected_row(&self, cx: &Context<Self>) -> Option<usize> {
        let node = self.selected?.item()?;
        let board = self.picture.read(cx).board()?;
        let row = board.rows.iter().position(|row| row.node == node)?;
        self.order.iter().position(|at| *at == row)
    }

    fn go_to(&mut self, row: usize, cx: &mut Context<Self>) {
        let last = self.order.len().saturating_sub(1);
        if let Some(node) = self.node_of(row.min(last), cx) {
            cx.emit(SideEvent::Select(node));
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let row = match (self.selected_row(cx), down) {
            (None, _) => 0,
            (Some(row), true) => row + 1,
            (Some(row), false) => row.saturating_sub(1),
        };
        self.go_to(row, cx);
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Target::Item(node)) = self.selected {
            cx.emit(SideEvent::Open(node));
        }
    }

    fn show_menu(&mut self, _: &ShowContextMenu, _: &mut Window, cx: &mut Context<Self>) {
        let area = self.probe.bounds();
        let top = self
            .selected_row(cx)
            .map_or(px(0.), |row| row_height(cx) * (row as f32 + 1.))
            + self.scroll.0.borrow().base_handle.offset().y;
        let mut at = area.origin;
        at.x += metrics::SPACE_M;
        at.y += top.clamp(px(0.), area.size.height);
        cx.emit(SideEvent::Menu {
            at,
            by_keyboard: true,
        });
    }

    fn pressed(
        &mut self,
        node: NodeId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        cx.emit(SideEvent::Select(node));
        match event.button {
            MouseButton::Right => cx.emit(SideEvent::Menu {
                at: event.position,
                by_keyboard: false,
            }),
            _ if event.click_count == 2 => cx.emit(SideEvent::Open(node)),
            _ => {}
        }
    }

    fn choose(&mut self, list: ListOf, cx: &mut Context<Self>) {
        if self.list != list {
            self.list = list;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.emit(SideEvent::Show(list));
            cx.notify();
        }
    }

    fn step_choice(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.choices.step(delta, window, cx);
        let chosen = self.choices.current().cloned();
        let chosen = ListOf::ALL
            .into_iter()
            .find(|list| Some(list.id()) == chosen.as_deref());
        if let Some(chosen) = chosen {
            self.choose(chosen, cx);
        }
    }

    fn set_sort(&mut self, by: SortBy, descending: bool, cx: &mut Context<Self>) {
        self.sort = (by, descending);
        self.follow(cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn open_sort_menu(
        &mut self,
        button: Bounds<Pixels>,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (by, descending) = self.sort;
        let this = cx.weak_entity();
        let choice = |id: &'static str, name: &'static str, on, to: (SortBy, bool)| -> MenuEntry {
            let this = this.clone();
            MenuItem::new(id, name)
                .kind(MenuItemKind::Radio(on))
                .on_choose(move |_, cx| {
                    this.update(cx, |this, cx| this.set_sort(to.0, to.1, cx))
                        .ok();
                })
                .into()
        };
        let entries = vec![
            choice("size", "Size", by == SortBy::Size, (SortBy::Size, true)),
            choice("name", "Name", by == SortBy::Name, (SortBy::Name, false)),
            MenuEntry::Separator,
            choice("ascending", "Ascending", !descending, (by, false)),
            choice("descending", "Descending", descending, (by, true)),
        ];
        let options = MenuOptions {
            name: "Sort".into(),
            placement: Placement::Below(button),
            by_keyboard,
        };
        window.defer(cx, move |window, cx| {
            show_menu(entries, options, window, cx);
        });
    }

    fn head(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        self.choices
            .set_items(ListOf::ALL.map(ListOf::id), window, cx);
        self.choices.rest_on(self.list.id(), window);
        let choices = ListOf::ALL.map(|list| {
            let chosen = list == self.list;
            let id = format!("storage.largest.{}", list.id());
            div()
                .control(id, Role::Tab, list.title())
                .aria_selected(chosen)
                .when_some(self.choices.handle(list.id()), |tab, handle| {
                    tab.track_focus(&handle)
                })
                .relative()
                .flex()
                .items_center()
                .h(metrics::SMALL_BUTTON_SIZE)
                .px(metrics::SPACE_S)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .hover(|tab| tab.bg(colors.subtle_fill_color_secondary))
                .active(|tab| tab.bg(colors.subtle_fill_color_tertiary))
                .focus_ring(&theme)
                .keep_focus_on_click()
                .map(|tab| match chosen {
                    true => tab
                        .type_group_label(&theme.fonts)
                        .text_color(colors.text_fill_color_primary),
                    false => tab
                        .type_list(&theme.fonts)
                        .text_color(colors.text_fill_color_secondary),
                })
                .child(list.title())
                .when(chosen, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w(PILL.0)
                                    .h(PILL.1)
                                    .rounded(PILL.1 / 2.)
                                    .bg(colors.accent_fill_color_default),
                            ),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.choose(list, cx)))
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .child(
                div()
                    .control("storage.largest.lists", Role::TabList, "Lists")
                    .key_context(context::TOOLBAR)
                    .on_action(cx.listener(|this, _: &MoveLeft, window, cx| {
                        this.step_choice(-1, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &MoveRight, window, cx| {
                        this.step_choice(1, window, cx);
                    }))
                    .flex()
                    .gap(metrics::SPACE_XS)
                    .children(choices),
            )
            .child(
                IconButton::new("storage.largest.sort", IconName::Sort, "Sort")
                    .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
                    .track_focus(&self.sort_button)
                    .on_press({
                        let this = cx.weak_entity();
                        move |press, window, cx| {
                            let (button, by_keyboard) = (press.bounds, press.by_keyboard());
                            this.update(cx, |this, cx| {
                                this.open_sort_menu(button, by_keyboard, window, cx);
                            })
                            .ok();
                        }
                    }),
            )
    }

    fn row(
        &self,
        at: usize,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let picture = self.picture.read(cx);
        let row = picture.board()?.rows.get(*self.order.get(at)?)?.clone();
        let target = Some(Target::Item(row.node));
        let (selected, hovered) = (picture.selected == target, picture.hovered == target);
        let lit = picture.is_lit(row.category);
        let theme = cx.theme();
        let colors = theme.colors;
        let (mark, _) = colors_of(row.category, &colors);
        // The mark fades as its tile does. Fading the texts too would make them unreadable, so they only step back.
        let (mark, strong) = match lit {
            true => (mark, colors.text_fill_color_primary),
            false => (mark.opacity(FADED), colors.text_fill_color_secondary),
        };
        let fill = match (selected, hovered) {
            (true, false) => colors.bex_selection_fill,
            (true, true) => colors.bex_selection_fill_hover,
            (false, true) => colors.subtle_fill_color_secondary,
            (false, false) => colors.subtle_fill_color_transparent,
        };
        let node = row.node;
        let name: SharedString = format!("{}, {}", row.name, row.size_text).into();
        Some(
            div()
                .control(format!("storage.largest.row:{at}"), Role::ListItem, name)
                .aria_selected(selected)
                .h(row_height(cx))
                .w_full()
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .pl(metrics::SPACE_S)
                // Beside the scroll bar and not below it.
                .pr(metrics::SCROLLBAR_LANE)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .bg(fill)
                .when(!selected && !hovered, |row| {
                    row.hover(|row| row.bg(colors.subtle_fill_color_secondary))
                })
                .when(selected && focused, |row| {
                    row.shadow(focus_ring_shadows(&theme))
                })
                .type_list(&theme.fonts)
                .child(
                    div()
                        .flex_none()
                        .w(MARK.0)
                        .h(MARK.1)
                        .rounded(metrics::TILE_CORNER_RADIUS)
                        .bg(mark),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_color(strong)
                                .child(Label::new(row.name).shorten(Shorten::Middle)),
                        )
                        .child(
                            div()
                                .text_color(colors.text_fill_color_secondary)
                                .child(Label::new(row.folder).shorten(Shorten::Middle)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_end()
                        .tabular_digits()
                        .text_color(strong)
                        .child(row.size_text)
                        .children(row.other_size.map(|size| {
                            div()
                                .text_color(colors.text_fill_color_secondary)
                                .child(size)
                        })),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event, window, cx| {
                        this.pressed(node, event, window, cx)
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event, window, cx| {
                        this.pressed(node, event, window, cx)
                    }),
                )
                // The tile on the map answers.
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    let target = Some(Target::Item(node));
                    this.picture.update(cx, |picture, cx| match inside {
                        true => picture.hover(target, cx),
                        false if picture.hovered == target => picture.hover(None, cx),
                        false => {}
                    });
                })),
        )
    }
}

/// A name above its folder, at the text size of Windows.
fn row_height(cx: &App) -> Pixels {
    let line = LIST.scaled(cx.theme().fonts.scale).line_height;
    line * 2. + ROW_PADDING
}

impl Render for SideList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = window.last_input_was_keyboard() && self.focus.is_focused(window);
        let count = self.order.len();
        let theme = cx.theme();
        let (colors, fonts) = (theme.colors, theme.fonts.clone());
        // Otherwise the row says where the keyboard is.
        let has_ring = focused && self.selected_row(cx).is_none();
        let empty = count == 0 && self.picture.read(cx).board().is_some();
        let head = self.head(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XS)
            .child(head)
            .child(
                div()
                    .control("storage.largest", Role::List, self.list.name())
                    .key_context(context::STORAGE)
                    .track_focus(&self.focus)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .probe_bounds(&self.probe)
                    .when(has_ring, |list| {
                        list.rounded(metrics::CONTROL_CORNER_RADIUS)
                            .shadow(focus_ring_shadows(&theme))
                    })
                    .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
                    .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
                    .on_action(cx.listener(|this, _: &MoveFirst, _, cx| this.go_to(0, cx)))
                    .on_action(cx.listener(|this, _: &MoveLast, _, cx| this.go_to(usize::MAX, cx)))
                    // They mean something on the map only.
                    .on_action(|_: &MoveLeft, _, _| {})
                    .on_action(|_: &MoveRight, _, _| {})
                    .on_action(cx.listener(Self::activate))
                    .on_action(cx.listener(Self::show_menu))
                    .when(empty, |list| {
                        list.child(
                            div()
                                .p(metrics::SPACE_S)
                                .type_list(&fonts)
                                .text_color(colors.text_fill_color_secondary)
                                .child("Nothing here takes up space."),
                        )
                    })
                    .child(
                        uniform_list(
                            "storage.largest.rows",
                            count,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|at| this.row(at, focused, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .child(Scrollbar::for_list(
                        "storage.largest.scrollbar",
                        &self.scroll,
                    )),
            )
    }
}
