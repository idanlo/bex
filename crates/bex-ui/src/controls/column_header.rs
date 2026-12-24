//! The names over the columns of a list.

use gpui::{
    App, ClickEvent, Context, DispatchPhase, Div, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, canvas,
    container_query, div, point, prelude::FluentBuilder as _, px,
};

use super::{Label, Splitter, on_escape};
use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation,
    ElevationExt as _, FocusExt as _, Icon, IconName, Roving, TypeExt as _, list_text_width,
    metrics,
};

/// No column can be made wider than this.
const MAX_WIDTH: Pixels = px(4000.);
/// How far the pointer goes before a press on a header moves the column, as in Windows.
const DRAG_THRESHOLD: Pixels = px(4.);
/// How far above or below the header the pointer can be and still move the column.
const DRAG_REACH: Pixels = px(48.);
/// Distance of a divider from the top and the bottom of the header.
const DIVIDER_INSET: Pixels = px(6.);

/// How wide a column is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    /// The room the other columns leave.
    Fill,
    /// This much.
    Fixed(Pixels),
}

/// One column of a list: its header and the place of its cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Which column this is, in ids, events and settings: `modified`.
    pub key: SharedString,
    /// What the header says: "Date modified".
    pub name: SharedString,
    /// How wide it is now.
    pub width: ColumnWidth,
    /// It never gets narrower than this.
    pub min: Pixels,
    /// Its text ends at the right edge. For numbers.
    pub right_aligned: bool,
    /// The first click on it sorts from the end: newest or largest first.
    pub descending_first: bool,
    /// It can't be dragged to another place, and nothing can be put in front of it.
    pub pinned: bool,
}

impl Column {
    /// A column of a fixed width. It can get as narrow as [`metrics::COLUMN_MIN_WIDTH`].
    pub fn new(key: impl Into<SharedString>, name: impl Into<SharedString>, width: Pixels) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            width: ColumnWidth::Fixed(width),
            min: metrics::COLUMN_MIN_WIDTH,
            right_aligned: false,
            descending_first: false,
            pinned: false,
        }
    }

    /// The column of the names: it takes the room the others leave, stays in front, and is never narrower than
    /// [`metrics::NAME_COLUMN_MIN_WIDTH`].
    pub fn main(key: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            width: ColumnWidth::Fill,
            min: metrics::NAME_COLUMN_MIN_WIDTH,
            pinned: true,
            ..Self::new(key, name, px(0.))
        }
    }

    /// Its text ends at the right edge. For numbers.
    pub fn right_aligned(mut self) -> Self {
        self.right_aligned = true;
        self
    }

    /// The first click on it sorts from the end: newest first for dates, largest first for sizes.
    pub fn descending_first(mut self) -> Self {
        self.descending_first = true;
        self
    }

    /// The box of a cell in this column, for the header and for every row. This is what keeps them in line.
    ///
    /// The cells of a row go into [`ColumnHeader::cells`].
    pub fn cell(&self) -> Div {
        div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .px(metrics::SPACE_S)
            .when(self.right_aligned, |cell| cell.justify_end())
            .map(|cell| match self.width {
                ColumnWidth::Fill => cell.flex_1().min_w(self.min),
                ColumnWidth::Fixed(width) => cell.flex_none().w(width),
            })
    }

    fn min_width(&self) -> Pixels {
        match self.width {
            ColumnWidth::Fill => self.min,
            ColumnWidth::Fixed(width) => width,
        }
    }
}

/// The widths `columns` get in a row that is `room` wide. The same sum the layout makes.
fn widths(columns: &[Column], room: Pixels) -> Vec<Pixels> {
    let fixed = columns.iter().fold(px(0.), |sum, column| {
        sum + match column.width {
            ColumnWidth::Fixed(width) => width,
            ColumnWidth::Fill => px(0.),
        }
    });
    let filling = columns
        .iter()
        .filter(|column| column.width == ColumnWidth::Fill)
        .count()
        .max(1);
    columns
        .iter()
        .map(|column| match column.width {
            ColumnWidth::Fixed(width) => width,
            ColumnWidth::Fill => ((room - fixed) / filling as f32).max(column.min),
        })
        .collect()
}

/// What the header tells the list. Subscribe with `cx.subscribe_in`.
///
/// The header has already changed itself when it says so: the arrow and the widths are the new ones.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnHeaderEvent {
    /// Sort by this column.
    Sort {
        /// The key of the column.
        column: SharedString,
        /// From the end: newest, largest, Z to A.
        descending: bool,
    },
    /// A width has its final value: save [`ColumnHeader::columns`]. While a divider moves only `cx.observe` tells.
    Resized,
    /// Make this column as wide as its content: measure the loaded rows and call [`ColumnHeader::fit`].
    Fit {
        /// The key of the column.
        column: SharedString,
    },
    /// The columns have a new order: save [`ColumnHeader::columns`].
    Moved,
    /// Open the header menu.
    Menu {
        /// The key of the column, or `None` behind the last one.
        column: Option<SharedString>,
        /// Where, in the window.
        position: Point<Pixels>,
        /// The Menu key opened it: no animation, and the first item is highlighted.
        by_keyboard: bool,
    },
}

/// The names over the columns of a list, with the arrow of the sort order and dividers to drag.
///
/// It is an entity that keeps the columns, their order and their widths, and rows take their cells from it, so that a
/// row is in line with the header in the same frame, also while a divider moves:
///
/// ```
/// use bex_ui::{Column, ColumnHeader, ColumnHeaderEvent};
/// use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px};
///
/// struct Files {
///     header: Entity<ColumnHeader>,
/// }
///
/// impl Files {
///     fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
///         let header = cx.new(|cx| {
///             ColumnHeader::new(
///                 "files.header",
///                 vec![
///                     Column::main("name", "Name"),
///                     Column::new("modified", "Date modified", px(156.)).descending_first(),
///                     Column::new("size", "Size", px(92.)).right_aligned().descending_first(),
///                 ],
///                 cx,
///             )
///         });
///         // Draws the rows again when a width changes.
///         cx.observe(&header, |_, _, cx| cx.notify()).detach();
///         cx.subscribe_in(&header, window, |_, _, event, _, _| match event {
///             ColumnHeaderEvent::Sort { column, descending } => println!("sort by {column}, {descending}"),
///             ColumnHeaderEvent::Fit { column } => println!("measure {column}, then header.fit(..)"),
///             _ => {}
///         })
///         .detach();
///         Self { header }
///     }
///
///     fn row(&self, texts: [&'static str; 3], cx: &Context<Self>) -> impl IntoElement {
///         let header = self.header.read(cx);
///         let cells = header.columns().iter().zip(texts).map(|(column, text)| column.cell().child(text));
///         header.row().h(px(28.)).child(header.cells().children(cells))
///     }
/// }
///
/// impl Render for Files {
///     fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
///         div().child(self.header.clone()).child(self.row(["report.pdf", "Today", "3 MB"], cx))
///     }
/// }
/// ```
///
/// A click sorts, a second one turns the order around. Dragging a divider resizes the column before it, and the first
/// time also gives the column that fills the room the width it has, as File Explorer does: otherwise the divider would
/// not follow the pointer. A double click asks for a [`ColumnHeaderEvent::Fit`]. Dragging a header moves the column. Esc
/// ends either drag and puts everything back.
///
/// For the keyboard the header is one stop, with the arrows between the columns, Enter and Space to sort, and the Menu
/// key. Tab goes on to the divider of that column, where the arrows resize by 8 px. Draw it beside the element that has
/// the key context `FileList` and not inside: the keys of the list would come first.
pub struct ColumnHeader {
    id: SharedString,
    columns: Vec<Column>,
    /// The key of the column, and whether it goes from the end.
    sort: Option<(SharedString, bool)>,
    roving: Roving,
    /// The divider of the column the keyboard is on.
    divider: FocusHandle,
    /// The list, when it scrolls sideways.
    scroll: Option<ScrollHandle>,
    /// How wide the columns are on the screen.
    laid_out: Vec<Pixels>,
    probe: BoundsProbe,
    press: Option<HeaderPress>,
    /// The button that comes up now ends a move and is not a click.
    moved: bool,
    /// The columns before a divider was dragged, for Esc.
    before: Option<Vec<Column>>,
}

/// A header that is held with the mouse.
struct HeaderPress {
    column: usize,
    /// From the left edge of the column to the pointer.
    grip: Pixels,
    start: Point<Pixels>,
    pointer: Point<Pixels>,
    /// The pointer went far enough to move the column, and Esc puts it back.
    held: Option<Subscription>,
}

impl EventEmitter<ColumnHeaderEvent> for ColumnHeader {}

impl ColumnHeader {
    /// A header with these columns, sorted by none. The automation id of a column is `id` with its key: with
    /// `files.header` it is `files.header.modified`.
    pub fn new(id: impl Into<SharedString>, columns: Vec<Column>, cx: &mut Context<Self>) -> Self {
        Self {
            id: id.into(),
            columns,
            sort: None,
            roving: Roving::new(),
            divider: cx.focus_handle(),
            scroll: None,
            laid_out: Vec::new(),
            probe: BoundsProbe::new(),
            press: None,
            moved: false,
            before: None,
        }
    }

    /// Moves sideways with the list, which scrolls when its columns need more room than there is.
    pub fn follow(mut self, scroll: &ScrollHandle) -> Self {
        self.scroll = Some(scroll.clone());
        self
    }

    /// The columns from left to right, with their widths. Rows make their cells from them.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// Shows other columns, for another folder or after a choice in the header menu.
    pub fn set_columns(&mut self, columns: Vec<Column>, cx: &mut Context<Self>) {
        if self.columns != columns {
            self.columns = columns;
            self.press = None;
            self.before = None;
            cx.notify();
        }
    }

    /// The key of the column the list is sorted by, and whether it goes from the end.
    pub fn sort(&self) -> Option<(&SharedString, bool)> {
        self.sort
            .as_ref()
            .map(|(column, descending)| (column, *descending))
    }

    /// Shows the arrow over a column, or no arrow. It sends no event.
    pub fn set_sort(&mut self, sort: Option<(SharedString, bool)>, cx: &mut Context<Self>) {
        if self.sort != sort {
            self.sort = sort;
            cx.notify();
        }
    }

    /// The box of a row, for a height and [`ColumnHeader::cells`]. It is as wide as the list and at least as wide as the
    /// columns.
    pub fn row(&self) -> Div {
        div().relative().w_full().min_w(self.list_width())
    }

    /// The part of a row under the names of the columns, to put the cells in. The fill of a selected row goes on it.
    ///
    /// It takes its size from the row and gives none back: a list that scrolls sideways asks its first row how wide it
    /// would like to be, and the answer must not be the length of a file name.
    pub fn cells(&self) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(metrics::LIST_MARGIN_START)
            .right(metrics::LIST_MARGIN_END)
            .flex()
    }

    /// The room a row needs without its margins. When the list is narrower it scrolls sideways.
    pub fn row_width(&self) -> Pixels {
        self.columns
            .iter()
            .fold(px(0.), |sum, column| sum + column.min_width())
    }

    /// The room the list needs, for [`crate::ScrollPane::across`]: the columns and the margins beside them.
    pub fn list_width(&self) -> Pixels {
        self.row_width() + metrics::LIST_MARGIN_START + metrics::LIST_MARGIN_END
    }

    /// Makes a column as wide as the widest text in it, and never narrower than its header.
    ///
    /// `content` is that text with everything beside it, such as the icon of a name, but without the padding of the
    /// cell. [`list_text_width`] measures one text.
    pub fn fit(
        &mut self,
        column: &str,
        content: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.columns.iter().position(|other| other.key == column) else {
            return;
        };
        let header = list_text_width(&self.columns[index].name, &cx.theme().fonts, window)
            + metrics::SPACE_XS
            + metrics::CHEVRON_SIZE;
        // One pixel more, or rounding cuts the last letter.
        let width = content.max(header).ceil() + metrics::SPACE_S * 2. + px(1.);
        self.resize(index, width, cx);
        self.finish_resize(cx);
    }

    /// Whether the keyboard is on a column or on a divider.
    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.roving.contains_focus(window) || self.divider.is_focused(window)
    }

    fn finish_resize(&mut self, cx: &mut Context<Self>) {
        self.before = None;
        cx.emit(ColumnHeaderEvent::Resized);
    }

    fn cancel_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(columns) = self.before.take() {
            self.columns = columns;
            cx.notify();
        }
    }

    fn resize(&mut self, index: usize, width: Pixels, cx: &mut Context<Self>) {
        if self.before.is_none() {
            self.before = Some(self.columns.clone());
        }
        for (column, laid_out) in self.columns.iter_mut().zip(&self.laid_out) {
            if column.width == ColumnWidth::Fill {
                column.width = ColumnWidth::Fixed(*laid_out);
            }
        }
        if let Some(column) = self.columns.get_mut(index) {
            column.width = ColumnWidth::Fixed(width.round().clamp(column.min, MAX_WIDTH));
        }
        cx.notify();
    }

    fn sort_by(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(column) = self.columns.get(index) else {
            return;
        };
        let descending = match &self.sort {
            Some((key, descending)) if *key == column.key => !descending,
            _ => column.descending_first,
        };
        let column = column.key.clone();
        self.sort = Some((column.clone(), descending));
        cx.emit(ColumnHeaderEvent::Sort { column, descending });
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.roving.focused_id(window) else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "f10" if modifiers.shift => self.open_menu_at(&current, cx),
            _ if modifiers.modified() => return,
            "left" => self.roving.step(-1, window, cx),
            "right" => self.roving.step(1, window, cx),
            "home" => self.roving.step(isize::MIN, window, cx),
            "end" => self.roving.step(isize::MAX, window, cx),
            "menu" => self.open_menu_at(&current, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn open_menu_at(&mut self, column: &SharedString, cx: &mut Context<Self>) {
        let bounds = self.probe.bounds();
        let index = self.columns.iter().position(|other| other.key == *column);
        let left = self.lefts()[index.unwrap_or(0)];
        cx.emit(ColumnHeaderEvent::Menu {
            column: Some(column.clone()),
            // Under the line at the bottom, which is not part of the inside.
            position: point(
                bounds.left() + self.shift() + left,
                bounds.bottom() + metrics::STROKE_WIDTH,
            ),
            by_keyboard: true,
        });
    }

    /// Where the first column begins inside the header.
    fn shift(&self) -> Pixels {
        let scrolled = self
            .scroll
            .as_ref()
            .map_or(px(0.), |scroll| scroll.offset().x);
        metrics::LIST_MARGIN_START + scrolled
    }

    /// Where each column begins, and where the last one ends.
    fn lefts(&self) -> Vec<Pixels> {
        std::iter::once(px(0.))
            .chain(self.laid_out.iter().scan(px(0.), |left, width| {
                *left += *width;
                Some(*left)
            }))
            .collect()
    }

    /// Which gap the held column would go into, counted from the left, or `None` when it would stay.
    fn target_gap(&self) -> Option<usize> {
        let press = self.press.as_ref().filter(|press| press.held.is_some())?;
        let bounds = self.probe.bounds();
        if press.pointer.y < bounds.top() - DRAG_REACH
            || press.pointer.y > bounds.bottom() + DRAG_REACH
        {
            return None;
        }
        let x = press.pointer.x - bounds.left() - self.shift();
        let first = self
            .columns
            .iter()
            .take_while(|column| column.pinned)
            .count();
        let (gap, _) = self
            .lefts()
            .into_iter()
            .enumerate()
            .skip(first)
            .min_by_key(|(_, left)| (*left - x).abs())?;
        (gap != press.column && gap != press.column + 1).then_some(gap)
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(press) = &mut self.press else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button came up outside the window.
            self.press = None;
            cx.notify();
            return;
        }
        press.pointer = event.position;
        let pinned = self
            .columns
            .get(press.column)
            .is_none_or(|column| column.pinned);
        if press.held.is_none()
            && !pinned
            && (event.position.x - press.start.x).abs() >= DRAG_THRESHOLD
        {
            let this = cx.weak_entity();
            press.held = Some(on_escape(window, cx, move |_, cx| {
                this.update(cx, |this, cx| {
                    this.press = None;
                    // The button is still down, and when it comes up that is no click.
                    this.moved = true;
                    cx.notify();
                })
                .ok();
            }));
        }
        if press.held.is_some() {
            cx.notify();
        }
    }

    fn on_release(&mut self, cx: &mut Context<Self>) {
        let gap = self.target_gap();
        let Some(press) = self.press.take() else {
            return;
        };
        self.moved = press.held.is_some();
        if let Some(gap) = gap {
            let column = self.columns.remove(press.column);
            let place = if gap > press.column { gap - 1 } else { gap };
            self.columns.insert(place, column);
            cx.emit(ColumnHeaderEvent::Moved);
        }
        cx.notify();
    }

    fn content(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let room =
            (width - metrics::LIST_MARGIN_START - metrics::LIST_MARGIN_END).max(self.row_width());
        self.laid_out = widths(&self.columns, room);
        let lefts = self.lefts();
        let used = lefts.last().copied().unwrap_or_default();
        let keyboard = self.has_keyboard(window);
        let current = self.roving.current().cloned();
        let last = self.columns.len().saturating_sub(1);
        // The pressed look ends when the column starts to move.
        let held = self
            .press
            .as_ref()
            .filter(|press| press.held.is_some())
            .map(|press| press.column);

        let headers = self.columns.iter().enumerate().map(|(index, column)| {
            let sorted = self
                .sort
                .as_ref()
                .filter(|(key, _)| *key == column.key)
                .map(|(_, descending)| *descending);
            column
                .cell()
                .control(
                    format!("{}.{}", self.id, column.key),
                    Role::ColumnHeader,
                    column.name.clone(),
                )
                .when_some(sorted, |header, descending| {
                    header.aria_description(if descending {
                        "Sorted, descending"
                    } else {
                        "Sorted, ascending"
                    })
                })
                .relative()
                .h_full()
                .when(held.is_none(), |header| {
                    header
                        .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                        .active(|style| style.bg(colors.subtle_fill_color_tertiary))
                })
                .when_some(self.roving.handle(&column.key), |header, handle| {
                    header.track_focus(&handle)
                })
                .focus_ring(&theme)
                .keep_focus_on_click()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, _| {
                        let left = this.lefts().get(index).copied().unwrap_or_default();
                        let origin = this.probe.bounds().left() + this.shift() + left;
                        this.moved = false;
                        this.press = Some(HeaderPress {
                            column: index,
                            grip: event.position.x - origin,
                            start: event.position,
                            pointer: event.position,
                            held: None,
                        });
                    }),
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    let moved = std::mem::take(&mut this.moved);
                    if matches!(event, ClickEvent::Keyboard(_)) || !moved {
                        this.sort_by(index, cx);
                    }
                }))
                .child(Label::new(column.name.clone()))
                .when_some(sorted, |header, descending| {
                    header.child(
                        div().flex_none().ml(metrics::SPACE_XS).child(
                            Icon::new(if descending {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronUp
                            })
                            .size(metrics::CHEVRON_SIZE)
                            .color(colors.text_fill_color_secondary),
                        ),
                    )
                })
                // Behind the last column only when it ends before the list does.
                .when(index < last || used < room, |header| {
                    header.child(
                        div()
                            .absolute()
                            .right_0()
                            .top(DIVIDER_INSET)
                            .bottom(DIVIDER_INSET)
                            .w(metrics::STROKE_WIDTH)
                            .bg(colors.divider_stroke_color_default),
                    )
                })
        });
        let headers: Vec<_> = headers.collect();

        // Over the headers and not in them: half of each zone lies over the next column.
        let zones: Vec<_> = self
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let this = cx.weak_entity();
                let resize = move |width: Pixels, _: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.resize(index, width, cx))
                        .ok();
                };
                let this = cx.weak_entity();
                let finish = move |_: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.finish_resize(cx)).ok();
                };
                let this = cx.weak_entity();
                let cancel = move |_: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.cancel_resize(cx)).ok();
                };
                let (this, key) = (cx.weak_entity(), column.key.clone());
                let fit = move |_: &mut Window, cx: &mut App| {
                    this.update(cx, |_, cx| {
                        cx.emit(ColumnHeaderEvent::Fit {
                            column: key.clone(),
                        });
                    })
                    .ok();
                };
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(lefts[index + 1] - metrics::RESIZE_ZONE / 2.)
                    .child(
                        Splitter::new(
                            format!("{}.{}.resize", self.id, column.key),
                            format!("Resize {}", column.name),
                            self.laid_out[index],
                            column.min,
                            MAX_WIDTH,
                        )
                        // As wide as the list. Nobody wants the widest there is with one key.
                        .end(width - metrics::LIST_MARGIN_START - metrics::LIST_MARGIN_END)
                        .when(keyboard && current.as_ref() == Some(&column.key), |zone| {
                            zone.track_focus(&self.divider.clone().tab_index(0).tab_stop(true))
                        })
                        .on_resize(resize)
                        .on_finish(finish)
                        .on_cancel(cancel)
                        .on_reset(fit),
                    )
            })
            .collect();

        let ghost = self
            .press
            .as_ref()
            .filter(|press| press.held.is_some())
            .and_then(|press| {
                let column = self.columns.get(press.column)?;
                let bounds = self.probe.bounds();
                Some(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .left(press.pointer.x - press.grip - bounds.left() - self.shift())
                        .w(self.laid_out[press.column])
                        .flex()
                        .items_center()
                        .px(metrics::SPACE_S)
                        .when(column.right_aligned, |ghost| ghost.justify_end())
                        .rounded(metrics::CONTROL_CORNER_RADIUS)
                        .bg(colors.solid_background_fill_color_quarternary.opacity(0.9))
                        .elevation(Elevation::Tooltip, &theme)
                        .child(Label::new(column.name.clone())),
                )
            });
        let gap = self.target_gap().map(|gap| {
            div()
                .absolute()
                .top_0()
                .h_full()
                .left(lefts[gap] - metrics::STROKE_WIDTH_THICK / 2.)
                .w(metrics::STROKE_WIDTH_THICK)
                .bg(colors.accent_fill_color_default)
        });

        div()
            .absolute()
            .top_0()
            .h_full()
            .left(self.shift())
            .w(room)
            .flex()
            .children(headers)
            .children(zones)
            .children(gap)
            .children(ghost)
    }

    /// Listens to the pointer while a header is held, wherever it goes. It is there in every frame: the pointer can move
    /// before the frame after the press is drawn.
    fn listener(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let header = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        header
                            .update(cx, |this, cx| this.on_drag(event, window, cx))
                            .ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        this.update(cx, |this, cx| this.on_release(cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

impl Focusable for ColumnHeader {
    /// The column the keyboard was on last. Until the header was drawn once, its divider.
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.roving
            .current()
            .and_then(|current| self.roving.handle(current))
            .unwrap_or_else(|| self.divider.clone())
    }
}

impl Render for ColumnHeader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.roving.set_items(
            self.columns.iter().map(|column| column.key.clone()),
            window,
            cx,
        );
        let theme = cx.theme();
        let this = cx.weak_entity();
        div()
            .control(self.id.clone(), Role::Group, "Columns")
            .relative()
            .flex_none()
            .w_full()
            .h(theme.sizes.columnheader_height)
            .overflow_hidden()
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_secondary)
            .border_b_1()
            .border_color(theme.colors.divider_stroke_color_default)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    let x = event.position.x - this.probe.bounds().left() - this.shift();
                    let column = this
                        .lefts()
                        .windows(2)
                        .position(|sides| sides[0] <= x && x < sides[1])
                        .and_then(|index| this.columns.get(index))
                        .map(|column| column.key.clone());
                    cx.stop_propagation();
                    cx.emit(ColumnHeaderEvent::Menu {
                        column,
                        position: event.position,
                        by_keyboard: false,
                    });
                }),
            )
            .probe_bounds(&self.probe)
            .child(container_query(move |size, window, cx| {
                this.update(cx, |this, cx| {
                    this.content(size.width, window, cx).into_any_element()
                })
                .unwrap_or_else(|_| gpui::Empty.into_any_element())
            }))
            .child(self.listener(cx))
    }
}

#[cfg(test)]
mod tests;
