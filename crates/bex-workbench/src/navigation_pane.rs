//! The navigation pane: a tree whose sections come from other crates.

mod drag;

use std::{ops::Range, rc::Rc, time::Instant};

use bex_core::Location;
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation,
    ElevationExt as _, FocusExt as _, Icon, IconName, IconSource, LIST, Label, Meter, Scrollbar,
    TooltipExt as _, TooltipPlacement, TypeExt as _, metrics,
};
use gpui::{
    App, ClickEvent, Context, DismissEvent, Div, Entity, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, canvas, div,
    point, prelude::FluentBuilder as _, px,
};

use crate::{
    DropPart, MenuEntry, MenuOptions, OpenIn, OverlayStack, Placement, TabEvent,
    actions::{
        Activate, ActivateInNewTab, Collapse, Expand, ExpandAll, MoveDown, MoveFirst, MoveLast,
        MoveLeft, MoveRight, MoveRowDown, MoveRowUp, MoveUp, ShowContextMenu,
    },
    context, nav_key,
    registry::{PathTaker, Registry, accept_drops, accept_paths},
    show_menu,
    workbench::{Workbench, WorkbenchEvent},
};

pub use drag::NavGap;

/// Extra space above a section header.
const HEADER_SPACE: Pixels = px(6.);
/// Rows drawn beyond both ends of what is visible, so that fast scrolling never shows a gap.
const OVERSCAN: usize = 4;
/// The pane's height before it was drawn once. Too much is better than a gap in the first frame.
const ASSUMED_HEIGHT: Pixels = px(1200.);
/// What the name of a drive keeps, with text of the usual size, before "Not connected" gives way to it: its letter and
/// the beginning.
const DRIVE_NAME_MIN: Pixels = px(64.);
/// What is left at its place of a row that is held with the mouse. As much as of an icon that is cut.
const HELD_OPACITY: f32 = 0.5;

/// One row of the navigation pane, with the rows inside it.
///
/// A section builds these when the pane asks. It is cheap data: keep names and details ready as [`SharedString`]s
/// instead of formatting them here.
#[derive(Clone)]
pub struct NavNode {
    /// The automation id: `nav.pinned`, `nav.pinned:Downloads`, `nav.drive:C`. It also names the row for
    /// [`NavSection::activate`] and [`NavSection::set_expanded`], so it is unique in the pane.
    pub id: SharedString,
    /// The text.
    pub name: SharedString,
    /// Matched against [`crate::TabItem::nav_keys`] to highlight where the current tab is.
    pub key: Option<SharedString>,
    /// The place it stands for. Files can be dropped on it, see [`crate::register_drop_targets`].
    pub location: Option<Location>,
    /// For a row without a `location` that takes files all the same: the Recycle Bin.
    pub takes_paths: Option<PathTaker>,
    /// The icon. Section headers have none.
    pub icon: Option<IconSource>,
    /// Text at the right end: "71 GB free". Beside a `meter`, which says the same, it is shown only when the whole name
    /// fits as well. The other text of a drive, "Not connected", goes when only its letter would be left of the name.
    pub detail: Option<SharedString>,
    /// What a screen reader adds: "71 GB free of 476 GB, 85% used". Also the row's tooltip, before the `source`.
    pub description: Option<SharedString>,
    /// Who put the row here, if that was another program: "Pinned in File Explorer". It ends the name for a screen reader
    /// and the tooltip.
    pub source: Option<SharedString>,
    /// How full a drive is, from 0 to 1. It makes the row higher and puts a meter under the name.
    pub meter: Option<f32>,
    /// What it opens is gone or does not answer. The row stays, greyed.
    pub unavailable: bool,
    /// The person can put it at another place among the movable rows of its section: [`NavSection::move_row`].
    pub movable: bool,
    /// For a header: folders can be dropped between the movable rows of the section. See [`crate::nav_gap`].
    pub takes_folders: bool,
    /// Whether the row can be opened, and whether it is.
    pub expanded: Option<bool>,
    /// The rows inside, when it is expanded.
    pub children: Vec<NavNode>,
}

impl NavNode {
    /// A plain row without children.
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        icon: impl Into<IconSource>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            key: None,
            location: None,
            takes_paths: None,
            icon: Some(icon.into()),
            detail: None,
            description: None,
            source: None,
            meter: None,
            unavailable: false,
            movable: false,
            takes_folders: false,
            expanded: None,
            children: Vec::new(),
        }
    }

    /// A section header: a name with a chevron, and the rows of the section.
    pub fn header(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        expanded: bool,
        children: Vec<NavNode>,
    ) -> Self {
        Self {
            icon: None,
            expanded: Some(expanded),
            children,
            ..Self::new(id, name, IconName::Folder)
        }
    }

    /// Sets the place it stands for, and with it the key.
    pub fn location(mut self, location: Location) -> Self {
        self.key = Some(nav_key(&location));
        self.location = Some(location);
        self
    }

    /// Sets the key of a row that stands for no [`Location`].
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }

    fn is_header(&self) -> bool {
        self.icon.is_none()
    }
}

/// A part of the navigation pane: Pinned, This PC, S3. Register it with [`crate::register_nav_section`].
///
/// It is one entity for all windows. Call `cx.notify()` when its rows change; the panes watch it.
pub trait NavSection: Sized + 'static {
    /// The rows, top to bottom, with the children of the expanded ones. Called while drawing: from memory only.
    ///
    /// A section is usually one [`NavNode::header`]. Home is a single plain row.
    fn nodes(&self, cx: &App) -> Vec<NavNode>;

    /// A row was opened or closed with its chevron, or a header was clicked. Remember it, start reading the children if
    /// they are not known, and notify.
    fn set_expanded(
        &mut self,
        id: &SharedString,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    /// `*` on the number pad: open the row and what is inside it, as far as that is cheap. Reading a whole disk is not.
    /// Opens only the row by default.
    fn expand_all(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.set_expanded(id, true, window, cx);
    }

    /// A row was chosen. Open what it stands for in `workbench`, with [`Workbench::open_location`] for a place.
    fn activate(
        &mut self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    /// A row that is [movable](NavNode::movable) was put before another one, or behind the last of them.
    fn move_row(
        &mut self,
        _id: &SharedString,
        _before: Option<&SharedString>,
        _cx: &mut Context<Self>,
    ) {
    }

    /// Ctrl+Shift+E: open the rows that lead to the first of `keys` this section knows, which are the current tab's
    /// [`crate::TabItem::nav_keys`]. Reading children can take a while; notify when they are there.
    fn reveal(&mut self, _keys: &[SharedString], _window: &mut Window, _cx: &mut Context<Self>) {}

    /// The context menu of a row. None by default.
    fn menu(
        &mut self,
        _id: &SharedString,
        _workbench: &Entity<Workbench>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        Vec::new()
    }
}

/// [`NavSection`] without its type.
pub(crate) trait NavSectionHandle {
    fn nodes(&self, cx: &App) -> Vec<NavNode>;
    fn set_expanded(&self, id: &SharedString, expanded: bool, window: &mut Window, cx: &mut App);
    fn expand_all(&self, id: &SharedString, window: &mut Window, cx: &mut App);
    fn activate(
        &self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    );
    fn move_row(&self, id: &SharedString, before: Option<&SharedString>, cx: &mut App);
    fn reveal(&self, keys: &[SharedString], window: &mut Window, cx: &mut App);
    fn menu(
        &self,
        id: &SharedString,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<MenuEntry>;
    fn observe(&self, cx: &mut Context<NavigationPane>) -> Subscription;
}

impl<S: NavSection> NavSectionHandle for Entity<S> {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        self.read(cx).nodes(cx)
    }

    fn set_expanded(&self, id: &SharedString, expanded: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |section, cx| {
            section.set_expanded(id, expanded, window, cx)
        });
    }

    fn expand_all(&self, id: &SharedString, window: &mut Window, cx: &mut App) {
        self.update(cx, |section, cx| section.expand_all(id, window, cx));
    }

    fn activate(
        &self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(cx, |section, cx| {
            section.activate(id, open_in, workbench, window, cx)
        });
    }

    fn move_row(&self, id: &SharedString, before: Option<&SharedString>, cx: &mut App) {
        self.update(cx, |section, cx| section.move_row(id, before, cx));
    }

    fn reveal(&self, keys: &[SharedString], window: &mut Window, cx: &mut App) {
        self.update(cx, |section, cx| section.reveal(keys, window, cx));
    }

    fn menu(
        &self,
        id: &SharedString,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<MenuEntry> {
        self.update(cx, |section, cx| section.menu(id, workbench, window, cx))
    }

    fn observe(&self, cx: &mut Context<NavigationPane>) -> Subscription {
        cx.observe(self, |pane, _, cx| {
            pane.rows = None;
            cx.notify();
        })
    }
}

/// A node as a line of the pane.
#[derive(Clone)]
struct Row {
    node: NavNode,
    section: usize,
    level: usize,
    /// Distance of its top from the top of the pane's content.
    top: Pixels,
    height: Pixels,
}

impl Row {
    /// Sections are not nested further than their first level, so a header's children are drawn one step in and
    /// everything below follows.
    fn indent(&self) -> Pixels {
        metrics::NAVPANE_INDENT * self.level as f32
    }

    fn bottom(&self) -> Pixels {
        self.top + self.height
    }
}

/// The view.
pub(crate) struct NavigationPane {
    workbench: WeakEntity<Workbench>,
    /// Around the pane: the keyboard is "in the pane" when it is in here.
    pub(crate) focus_handle: FocusHandle,
    /// The row the keyboard is on. One handle moves with it, so ten thousand rows need no more than one.
    row_focus: FocusHandle,
    focused: Option<SharedString>,
    /// Rows from the last time a section or a tab changed. Building them asks every section.
    rows: Option<Rc<Vec<Row>>>,
    /// The row height those were made with. It is a setting, and it follows the text size of Windows.
    row_height: Pixels,
    scroll: ScrollHandle,
    /// Whether the rows were drawn with room for the scroll bar.
    scrolls: bool,
    /// Where the row with the keyboard was drawn, for its menu.
    focused_bounds: BoundsProbe,
    section_count: usize,
    section_subscriptions: Vec<Subscription>,
    /// The current place was asked for and has no row yet, because its parents are still being read.
    revealing: bool,
    typed: TypeAhead,
    dragging: drag::Dragging,
    _subscriptions: [Subscription; 2],
}

impl NavigationPane {
    pub(crate) fn new(workbench: &Entity<Workbench>, cx: &mut Context<Self>) -> Self {
        Self {
            workbench: workbench.downgrade(),
            focus_handle: cx.focus_handle(),
            row_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            focused: None,
            rows: None,
            row_height: Pixels::ZERO,
            scroll: ScrollHandle::new(),
            scrolls: false,
            focused_bounds: BoundsProbe::new(),
            section_count: 0,
            section_subscriptions: Vec::new(),
            revealing: false,
            typed: TypeAhead::default(),
            dragging: drag::Dragging::default(),
            _subscriptions: [
                cx.subscribe(workbench, |_, _, event, cx| match event {
                    WorkbenchEvent::ActiveTabChanged
                    | WorkbenchEvent::ActiveTabUpdated(TabEvent::Location) => cx.notify(),
                    _ => {}
                }),
                cx.observe_global::<Registry>(|pane, cx| {
                    pane.rows = None;
                    cx.notify();
                }),
            ],
        }
    }

    /// Puts the keyboard on the current place, or on the row it was on when the tree does not show that place.
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        self.focused = self
            .current_row(&rows, cx)
            .or_else(|| self.focused_index(&rows))
            .or((!rows.is_empty()).then_some(0))
            .map(|index| rows[index].node.id.clone());
        window.focus(&self.row_focus, cx);
        self.reveal_focused(&rows);
        cx.notify();
    }

    /// Ctrl+Shift+E: opens the tree down to the current place and scrolls there. The keyboard stays where it is.
    pub(crate) fn reveal_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(keys) = self
            .workbench
            .upgrade()
            .and_then(|workbench| Some(workbench.read(cx).active_tab()?.nav_keys(cx)))
        else {
            return;
        };
        for (_, section) in Registry::get(cx).nav_sections.clone() {
            section.reveal(&keys, window, cx);
        }
        self.rows = None;
        self.revealing = true;
        cx.notify();
    }

    fn rows(&mut self, cx: &mut Context<Self>) -> Rc<Vec<Row>> {
        let sections = Registry::get(cx).nav_sections.clone();
        if sections.len() != self.section_count {
            self.section_count = sections.len();
            self.section_subscriptions = sections
                .iter()
                .map(|(_, section)| section.observe(cx))
                .collect();
        }
        let row_height = cx.theme().sizes.navpane_row_height;
        if let Some(rows) = &self.rows
            && self.row_height == row_height
        {
            return rows.clone();
        }
        self.row_height = row_height;
        let mut rows = Vec::new();
        let mut top = Pixels::ZERO;
        for (index, (_, section)) in sections.iter().enumerate() {
            let nodes = section.nodes(cx);
            flatten(nodes, index, 0, row_height, &mut top, &mut rows);
        }
        let rows = Rc::new(rows);
        self.rows = Some(rows.clone());
        rows
    }

    /// The deepest place that contains the current one: the tab lists its places outwards, and the first one that has
    /// a row here wins.
    fn current_row(&self, rows: &[Row], cx: &App) -> Option<usize> {
        let keys = self
            .workbench
            .upgrade()?
            .read(cx)
            .active_tab()?
            .nav_keys(cx);
        keys.iter().find_map(|key| {
            rows.iter()
                .position(|row| row.node.key.as_ref() == Some(key))
        })
    }

    fn focused_index(&self, rows: &[Row]) -> Option<usize> {
        let id = self.focused.as_ref()?;
        rows.iter().position(|row| row.node.id == *id)
    }

    /// The row the keyboard is on, or will be when it comes back.
    #[cfg(test)]
    pub(crate) fn focused_id(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    fn move_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if let Some(row) = rows.get(index) {
            self.focused = Some(row.node.id.clone());
            window.focus(&self.row_focus, cx);
            self.reveal_focused(&rows);
            cx.notify();
        }
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if rows.is_empty() {
            return;
        }
        let index = self
            .focused_index(&rows)
            .map_or(0, |index| index.saturating_add_signed(delta))
            .min(rows.len() - 1);
        self.move_to(index, window, cx);
    }

    /// Right opens a closed row, and goes to the first child of an open one.
    fn move_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let Some(index) = self.focused_index(&rows) else {
            return;
        };
        match rows[index].node.expanded {
            Some(false) => self.set_expanded(index, true, window, cx),
            Some(true)
                if rows
                    .get(index + 1)
                    .is_some_and(|next| next.level > rows[index].level) =>
            {
                self.move_to(index + 1, window, cx);
            }
            _ => {}
        }
    }

    /// Left closes an open row, and goes to the parent from a closed one.
    fn move_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let Some(index) = self.focused_index(&rows) else {
            return;
        };
        if rows[index].node.expanded == Some(true) {
            self.set_expanded(index, false, window, cx);
        } else if let Some(parent) = rows[..index]
            .iter()
            .rposition(|row| row.level < rows[index].level)
        {
            self.move_to(parent, window, cx);
        }
    }

    fn set_expanded(
        &mut self,
        index: usize,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rows(cx);
        let Some(row) = rows.get(index) else {
            return;
        };
        let section = Registry::get(cx).nav_sections[row.section].1.clone();
        section.set_expanded(&row.node.id, expanded, window, cx);
        self.rows = None;
        cx.notify();
    }

    /// The number pad: `+`, `-` and `*`.
    fn set_focused_expanded(
        &mut self,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rows(cx);
        if let Some(index) = self.focused_index(&rows)
            && rows[index].node.expanded == Some(!expanded)
        {
            self.set_expanded(index, expanded, window, cx);
        }
    }

    fn expand_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if let Some(row) = self.focused_index(&rows).map(|index| &rows[index])
            && row.node.expanded.is_some()
        {
            let section = Registry::get(cx).nav_sections[row.section].1.clone();
            section.expand_all(&row.node.id, window, cx);
            self.rows = None;
            cx.notify();
        }
    }

    fn activate(
        &mut self,
        index: usize,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rows(cx);
        let (Some(row), Some(workbench)) = (rows.get(index), self.workbench.upgrade()) else {
            return;
        };
        if row.node.is_header() {
            self.set_expanded(index, row.node.expanded != Some(true), window, cx);
            return;
        }
        let section = Registry::get(cx).nav_sections[row.section].1.clone();
        section.activate(&row.node.id, open_in, &workbench, window, cx);
        workbench.update(cx, |workbench, cx| workbench.close_nav_flyout(window, cx));
    }

    fn open_menu(
        &mut self,
        index: usize,
        placement: Placement,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rows(cx);
        let (Some(row), Some(workbench)) = (rows.get(index), self.workbench.upgrade()) else {
            return;
        };
        let section = Registry::get(cx).nav_sections[row.section].1.clone();
        let entries = section.menu(&row.node.id, &workbench, window, cx);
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

    fn reveal_focused(&self, rows: &[Row]) {
        if let Some(index) = self.focused_index(rows) {
            self.scroll_to(index, rows);
        }
    }

    fn scroll_to(&self, index: usize, rows: &[Row]) {
        let viewport = self.scroll.bounds().size.height;
        if viewport == Pixels::ZERO {
            return;
        }
        let (top, bottom) = (rows[index].top, rows[index].top + rows[index].height);
        let offset = self.scroll.offset();
        let y = if top < -offset.y {
            -top
        } else if bottom > viewport - offset.y {
            viewport - bottom
        } else {
            return;
        };
        self.scroll.set_offset(point(offset.x, y));
    }

    /// Letters look for a name.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform {
            return;
        }
        let Some(text) = keystroke.key_char.as_deref() else {
            return;
        };
        let rows = self.rows(cx);
        let Some(index) = self.focused_index(&rows) else {
            return;
        };
        cx.stop_propagation();
        let now = cx.background_executor().now();
        let names = rows.iter().map(|row| row.node.name.as_ref());
        if let Some(found) = self.typed.find(text, now, index, names) {
            self.move_to(found, window, cx);
        }
    }

    fn visible(&self, rows: &[Row]) -> Range<usize> {
        let height = self.scroll.bounds().size.height;
        let height = if height == Pixels::ZERO {
            ASSUMED_HEIGHT
        } else {
            height
        };
        let top = -self.scroll.offset().y;
        let first = rows.partition_point(|row| row.top + row.height < top);
        let last = rows.partition_point(|row| row.top < top + height);
        first.saturating_sub(OVERSCAN)..(last + OVERSCAN).min(rows.len())
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let node = &row.node;
        let focused = self.focused.as_ref() == Some(&node.id);
        let is_dragging = self.is_dragging_row();
        let now = cx.background_executor().now();
        let slide = self.slide(&node.id, now);
        let (away, settles) = slide.unwrap_or_default();
        let text = if node.unavailable {
            colors.text_fill_color_disabled
        } else {
            colors.text_fill_color_primary
        };
        let expanded = node.expanded;

        // The glyph has the room of an icon, and what can be hit reaches 4 px further on both sides and as high as the row.
        let reach = (metrics::TREE_CHEVRON_WIDTH - metrics::ICON_SIZE) / 2.;
        let chevron = div()
            .id("chevron")
            .flex_none()
            .w(metrics::TREE_CHEVRON_WIDTH)
            .h_full()
            .mx(-reach)
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(colors.text_fill_color_secondary)
            .when_some(expanded, |slot, open| {
                slot.child(Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                }))
                .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                .on_click(cx.listener(
                    move |pane, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        if !pane.ends_drag() {
                            pane.set_expanded(index, !open, window, cx);
                        }
                    },
                ))
            });

        let is_drive = letter_in(&node.name).is_some();
        let label = place_name(&node.id, &node.name);
        let name = div()
            .flex()
            .items_center()
            .gap(metrics::SPACE_S)
            .map(|line| {
                let label = label.min_w_0();
                // The meter shows the free space too, so its text goes before the name is cut. The icon shows that a
                // drive is not connected, so that text goes before the letter has no room.
                let label = match node.meter {
                    Some(_) => label.flex_auto(),
                    None if is_drive => label
                        .flex_auto()
                        .flex_basis(DRIVE_NAME_MIN * theme.fonts.scale),
                    None => return line.child(label.flex_1()),
                };
                // What has no room wraps, and the second line is not seen.
                line.flex_wrap()
                    .h(LIST.scaled(theme.fonts.scale).line_height)
                    .overflow_hidden()
                    .child(label)
            })
            .when_some(node.detail.clone(), |line, detail| {
                line.child(
                    div()
                        .debug_selector(|| format!("{}.detail", node.id))
                        .flex_none()
                        .tabular_digits()
                        .text_color(colors.text_fill_color_secondary)
                        .child(detail),
                )
            });

        let spoken = match &node.source {
            Some(source) => format!("{}, {}", node.name, uncapitalized(source)).into(),
            None => node.name.clone(),
        };
        // The name of a drive is often cut.
        let whole = is_drive.then_some(&node.name);
        let tip: Vec<&str> = [whole, node.description.as_ref(), node.source.as_ref()]
            .into_iter()
            .flatten()
            .map(SharedString::as_ref)
            .collect();
        let item = div()
            .control(node.id.clone(), Role::TreeItem, spoken)
            .aria_selected(selected)
            .aria_level(row.level + 1)
            .when_some(expanded, |item, open| item.aria_expanded(open))
            .when_some(node.description.clone(), |item, text| {
                item.aria_description(text)
            })
            .relative()
            .flex()
            .items_center()
            .h(row.height)
            .pl(metrics::SPACE_XS + row.indent())
            .pr(metrics::SPACE_S)
            .gap(metrics::SPACE_S)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(text)
            .when(selected, |item| item.bg(colors.subtle_fill_color_secondary))
            .when(!is_dragging, |item| {
                item.hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .active(|style| style.bg(colors.subtle_fill_color_tertiary))
            })
            .when(self.is_held(&node.id), |item| item.opacity(HELD_OPACITY))
            // Above the rows that make room for it.
            .when(settles, |item| {
                item.bg(colors.solid_background_fill_color_tertiary)
            })
            .when(focused, |item| {
                item.track_focus(&self.row_focus)
                    .probe_bounds(&self.focused_bounds)
            })
            .focus_ring(&theme)
            .keep_focus_on_click()
            .when(selected, |item| {
                item.child(
                    div()
                        .absolute()
                        .left_0()
                        .top((row.height - px(16.)) / 2.)
                        .w(px(3.))
                        .h(px(16.))
                        .rounded(metrics::TILE_CORNER_RADIUS)
                        .bg(colors.accent_fill_color_default),
                )
            })
            .child(chevron)
            .when_some(node.icon.clone(), |item, icon| item.child(Icon::new(icon)))
            .child(match node.meter {
                None => name.flex_1().min_w_0().into_any_element(),
                Some(fraction) => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(name)
                    .child(Meter::new(fraction).critical(fraction >= 0.9))
                    .into_any_element(),
            })
            .when(!tip.is_empty() && !is_dragging, |item| {
                item.tooltip_text(node.id.clone(), tip.join("\n"), TooltipPlacement::Right)
            })
            .on_mouse_down(MouseButton::Left, {
                let row = row.clone();
                cx.listener(move |pane, event: &MouseDownEvent, _, _| {
                    pane.press_row(&row, event.position);
                })
            })
            .on_click(cx.listener(move |pane, event: &ClickEvent, window, cx| {
                if matches!(event, ClickEvent::Mouse(_)) && pane.ends_drag() {
                    return;
                }
                let open_in = if event.modifiers().control {
                    OpenIn::Background
                } else {
                    OpenIn::Here
                };
                pane.activate(index, open_in, window, cx);
            }))
            .on_aux_click(cx.listener(move |pane, event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    pane.activate(index, OpenIn::Background, window, cx);
                } else if event.is_right_click() {
                    let placement = Placement::At(event.position());
                    pane.open_menu(index, placement, false, window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default());
        let item =
            match &node.takes_paths {
                Some(taker) => accept_paths(item, taker.clone()).drag_over::<ExternalPaths>(
                    |style, _, _, cx| style.bg(cx.theme().colors.bex_selection_fill_hover),
                ),
                None => item,
            };
        div()
            .absolute()
            .top(row.top + away)
            .left(metrics::SPACE_XS)
            .right(self.right_space())
            .child(accept_drops(
                item,
                node.location.clone(),
                DropPart::NavPane,
                &self.workbench,
                cx,
            ))
    }

    /// What the rows leave free at the right.
    fn right_space(&self) -> Pixels {
        match self.scrolls {
            true => metrics::SCROLLBAR_LANE,
            false => metrics::SPACE_XS,
        }
    }

    /// Whether there are more rows than fit.
    fn overflows(scroll: &ScrollHandle) -> bool {
        scroll.max_offset().y > Pixels::ZERO
    }

    /// Draws the rows once more when this frame showed that they need the scroll bar, or no longer do. That is known only
    /// after the layout.
    fn watch_overflow(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (pane, scroll, drawn) = (cx.weak_entity(), self.scroll.clone(), self.scrolls);
        canvas(
            move |_, window, cx| {
                if Self::overflows(&scroll) != drawn {
                    window.defer(cx, move |_, cx| {
                        pane.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }
}

fn flatten(
    nodes: Vec<NavNode>,
    section: usize,
    level: usize,
    row_height: Pixels,
    top: &mut Pixels,
    rows: &mut Vec<Row>,
) {
    for mut node in nodes {
        let children = std::mem::take(&mut node.children);
        if node.is_header() {
            *top += HEADER_SPACE;
        }
        let height = if node.meter.is_some() {
            row_height + metrics::NAVPANE_DRIVE_EXTRA_HEIGHT
        } else {
            row_height
        };
        let open = node.expanded == Some(true);
        rows.push(Row {
            node,
            section,
            level,
            top: *top,
            height,
        });
        *top += height;
        if open {
            flatten(children, section, level + 1, row_height, top, rows);
        }
    }
}

impl Render for NavigationPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = self.rows(cx);
        self.scrolls = Self::overflows(&self.scroll);
        let current = self.current_row(&rows, cx);
        // The Tab key lands on the current place, wherever the keyboard was in the tree the last time. While a menu of a
        // row is open, the keyboard is about to come back to that row.
        let at_rest = !self.focus_handle.contains_focused(window, cx)
            && OverlayStack::of(window, cx).read(cx).is_empty()
            && current.is_some();
        // The row with the keyboard can vanish when its parent closes. Something must stay reachable with Tab.
        if at_rest || self.focused_index(&rows).is_none() {
            self.focused = current
                .or((!rows.is_empty()).then_some(0))
                .map(|index| rows[index].node.id.clone());
        }
        if self.revealing
            && let Some(index) = current
        {
            self.revealing = false;
            self.scroll_to(index, &rows);
        }
        let height = rows.last().map_or(Pixels::ZERO, |row| row.top + row.height);
        self.go_on_dragging(&rows, window, cx);
        let visible = self.visible(&rows);
        // The focused row is always drawn, or the keyboard would lose its place while it is scrolled away.
        let focused = self
            .focused_index(&rows)
            .filter(|index| !visible.contains(index));
        let now = cx.background_executor().now();
        let mut order: Vec<usize> = visible.chain(focused).collect();
        // The row that has just been let go is drawn last, above the others.
        order.sort_by_key(|index| {
            let slide = self.slide(&rows[*index].node.id, now);
            slide.is_some_and(|(_, was_held)| was_held)
        });
        let drawn: Vec<_> = order
            .into_iter()
            .map(|index| {
                self.render_row(index, &rows[index], current == Some(index), cx)
                    .into_any_element()
            })
            .collect();

        div()
            .key_context(context::NAV_PANE)
            .track_focus(&self.focus_handle)
            // A click beside the rows leaves the keyboard where it is.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|pane, _: &MoveDown, window, cx| pane.step(1, window, cx)))
            .on_action(cx.listener(|pane, _: &MoveUp, window, cx| pane.step(-1, window, cx)))
            .on_action(cx.listener(|pane, _: &MoveFirst, window, cx| pane.move_to(0, window, cx)))
            .on_action(cx.listener(|pane, _: &MoveLast, window, cx| {
                let last = pane.rows(cx).len().saturating_sub(1);
                pane.move_to(last, window, cx);
            }))
            .on_action(cx.listener(|pane, _: &MoveRight, window, cx| pane.move_right(window, cx)))
            .on_action(cx.listener(|pane, _: &MoveLeft, window, cx| pane.move_left(window, cx)))
            .on_action(cx.listener(|pane, _: &Activate, window, cx| {
                let rows = pane.rows(cx);
                if let Some(index) = pane.focused_index(&rows) {
                    pane.activate(index, OpenIn::Here, window, cx);
                }
            }))
            .on_action(cx.listener(|pane, _: &ActivateInNewTab, window, cx| {
                let rows = pane.rows(cx);
                if let Some(index) = pane.focused_index(&rows) {
                    pane.activate(index, OpenIn::Background, window, cx);
                }
            }))
            .on_action(cx.listener(|pane, _: &Expand, window, cx| {
                pane.set_focused_expanded(true, window, cx);
            }))
            .on_action(cx.listener(|pane, _: &Collapse, window, cx| {
                pane.set_focused_expanded(false, window, cx);
            }))
            .on_action(cx.listener(|pane, _: &ExpandAll, window, cx| pane.expand_all(window, cx)))
            .on_action(cx.listener(|pane, _: &MoveRowUp, _, cx| pane.move_focused(false, cx)))
            .on_action(cx.listener(|pane, _: &MoveRowDown, _, cx| pane.move_focused(true, cx)))
            .on_action(cx.listener(|pane, _: &ShowContextMenu, window, cx| {
                let rows = pane.rows(cx);
                if let Some(index) = pane.focused_index(&rows) {
                    let placement = Placement::Below(pane.focused_bounds.bounds());
                    pane.open_menu(index, placement, true, window, cx);
                }
            }))
            .relative()
            .size_full()
            .type_list(&theme.fonts)
            .child(
                div()
                    .control("nav", Role::Tree, "Navigation pane")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_drag_move(cx.listener(|pane, event, _, cx| pane.files_dragged(event, cx)))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(height + metrics::SPACE_S)
                            .children(drawn)
                            .children(self.render_drag(&rows, cx)),
                    ),
            )
            .child(self.watch_overflow(cx))
            .child(self.track_drag(cx))
            .child(Scrollbar::vertical("nav.scrollbar", &self.scroll))
    }
}

/// "Pinned in File Explorer" as the end of a sentence: "pinned in File Explorer".
fn uncapitalized(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_lowercase);
    first.chain(chars.as_str().chars()).collect()
}

/// Where the letter is in the name of a drive, with the space before it: "Projects (P:)", "DVD Drive (D:) SETUP".
fn letter_in(name: &str) -> Option<Range<usize>> {
    let start = name.rfind(" (").filter(|start| {
        let mut rest = name[start + 2..].chars();
        rest.next()
            .is_some_and(|letter| letter.is_ascii_alphabetic())
            && rest.next() == Some(':')
            && rest.next() == Some(')')
    })?;
    Some(start..start + " (P:)".len())
}

/// The name of a place on one line, shortened where it is longer. People know a drive by its letter, so that is never what
/// a long name loses. `id` is that of the control it is in.
pub fn place_name(id: &SharedString, name: &SharedString) -> Div {
    let Some(letter) = letter_in(name) else {
        return div().child(Label::new(name.clone()));
    };
    let part = |part: &str| Label::new(part.to_owned());
    div()
        .flex()
        .child(part(&name[..letter.start]))
        .child(
            div()
                .debug_selector(|| format!("{id}.letter"))
                .flex_none()
                .whitespace_nowrap()
                .child(name[letter.clone()].to_owned()),
        )
        .child(part(&name[letter.end..]))
}

/// What was typed to find a name. After a second without typing it starts over.
#[derive(Default)]
struct TypeAhead {
    text: String,
    last: Option<Instant>,
}

impl TypeAhead {
    /// How long a pause ends the word.
    const PAUSE: std::time::Duration = std::time::Duration::from_secs(1);

    /// The row to go to. The same letter again goes to the next name that starts with it.
    fn find<'a>(
        &mut self,
        typed: &str,
        now: Instant,
        current: usize,
        names: impl ExactSizeIterator<Item = &'a str> + Clone,
    ) -> Option<usize> {
        if self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) > Self::PAUSE)
        {
            self.text.clear();
        }
        self.last = Some(now);
        let typed = typed.to_lowercase();
        let repeated = !self.text.is_empty() && self.text == typed;
        if !repeated {
            self.text.push_str(&typed);
        }
        // A first letter looks further down. More letters may still mean the row it is on.
        let start = if repeated || self.text == typed {
            current + 1
        } else {
            current
        };
        let count = names.len();
        let matches: Vec<bool> = names
            .map(|name| name.to_lowercase().starts_with(&self.text))
            .collect();
        (0..count)
            .map(|step| (start + step) % count)
            .find(|index| matches[*index])
    }
}

/// The pane over the list, in a window too narrow to have it beside the list.
pub(crate) struct NavFlyout {
    pane: Entity<NavigationPane>,
    focus_handle: FocusHandle,
}

impl NavFlyout {
    pub(crate) fn new(pane: Entity<NavigationPane>, cx: &mut Context<Self>) -> Self {
        Self {
            pane,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl EventEmitter<DismissEvent> for NavFlyout {}

impl Focusable for NavFlyout {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for NavFlyout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            // Esc and Tab work as in every other overlay.
            .key_context(context::DIALOG)
            .track_focus(&self.focus_handle)
            .size_full()
            .rounded_r(metrics::OVERLAY_CORNER_RADIUS)
            .bg(theme.colors.solid_background_fill_color_base)
            .border_1()
            .border_color(theme.colors.surface_stroke_color_flyout)
            .elevation(Elevation::Flyout, &theme)
            .child(self.pane.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn drives_have_a_letter() {
        let letter = |name: &'static str| letter_in(name).map(|at| &name[at]);
        assert_eq!(letter("Windows (C:)"), Some(" (C:)"));
        assert_eq!(letter(r"projects (\\nas) (P:)"), Some(" (P:)"));
        assert_eq!(letter("DVD Drive (D:) SETUP"), Some(" (D:)"));
        for name in [
            "Downloads",
            "Photos (old)",
            "Notes (é:)",
            "Cut (",
            "Cut (P:",
            "",
        ] {
            assert_eq!(letter(name), None, "{name}");
        }
    }

    #[test]
    fn typing_finds_names_and_starts_over_after_a_pause() {
        let names = ["Home", "Desktop", "Downloads", "Documents", "This PC"];
        let start = Instant::now();
        let mut typed = TypeAhead::default();
        let mut find = |text, seconds: f32, current| {
            let now = start + Duration::from_secs_f32(seconds);
            typed.find(text, now, current, names.iter().copied())
        };
        assert_eq!(find("d", 0.0, 0), Some(1));
        assert_eq!(find("o", 0.3, 1), Some(2));
        assert_eq!(find("c", 0.6, 2), Some(3));
        assert_eq!(find("t", 5.0, 3), Some(4), "a new word");
        assert_eq!(find("d", 9.0, 4), Some(1));
        assert_eq!(find("d", 9.2, 1), Some(2), "the same letter goes on");
        assert_eq!(find("d", 9.4, 2), Some(3));
        assert_eq!(find("x", 20.0, 3), None);
    }
}
