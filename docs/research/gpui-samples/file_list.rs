//! 100,000 rows in a details view: `uniform_list` virtualization, a pinned header, a scrollbar,
//! Explorer's mouse and keyboard selection rules, type-ahead, and UIA names for every row.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Action, App, Application, ClickEvent, Context, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    QuitMode, Role, ScrollStrategy, SharedString, TextOverflow, UniformListScrollHandle, Window,
    WindowOptions, actions, canvas, div, point, prelude::*, px, rgb, rgba, uniform_list,
};

const ROW_HEIGHT: Pixels = px(32.);
const HEADER_HEIGHT: Pixels = px(32.);
const NAME: Pixels = px(360.);
const MODIFIED: Pixels = px(160.);
const KIND: Pixels = px(140.);
const SIZE: Pixels = px(100.);
const TYPE_AHEAD_RESET: Duration = Duration::from_secs(1);

actions!(file_list, [SelectAll, ToggleFocused, Open]);

#[derive(Clone, Copy, PartialEq, Debug)]
enum To {
    Previous,
    Next,
    PageUp,
    PageDown,
    First,
    Last,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Selecting {
    /// Plain arrows: select only the new row.
    Replace,
    /// Shift: select from the anchor to the new row.
    Extend,
    /// Ctrl: move the focus rectangle and leave the selection alone.
    FocusOnly,
}

/// One action type with data, instead of eighteen unit structs. `no_json` skips the serde and
/// schemars bounds, which only matter for user-editable keymap files.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = file_list, no_json)]
struct Move(To, Selecting);

fn bind_keys(cx: &mut App) {
    let context = Some("FileList");
    for (key, to) in [
        ("up", To::Previous),
        ("down", To::Next),
        ("pageup", To::PageUp),
        ("pagedown", To::PageDown),
        ("home", To::First),
        ("end", To::Last),
    ] {
        for (modifier, selecting) in [
            ("", Selecting::Replace),
            ("shift-", Selecting::Extend),
            ("ctrl-", Selecting::FocusOnly),
        ] {
            // `KeyBinding::new` wants a literal, so build dynamic strings with `load`.
            cx.bind_keys(KeyBinding::load(
                &format!("{modifier}{key}"),
                Box::new(Move(to, selecting)),
                Some(Rc::new(
                    gpui::KeyBindingContextPredicate::parse("FileList").expect("valid context"),
                )),
                false,
                None,
                cx,
            ));
        }
    }
    cx.bind_keys([
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-space", ToggleFocused, context),
        KeyBinding::new("enter", Open, context),
    ]);
}

/// Text is formatted once, when the row is loaded. Cloning a `SharedString` bumps a refcount, so
/// a frame allocates nothing per cell.
struct Row {
    name: SharedString,
    modified: SharedString,
    kind: SharedString,
    size: SharedString,
}

struct FileList {
    rows: Vec<Row>,
    selected: Vec<bool>,
    selected_count: usize,
    /// The row the keyboard acts on.
    focused: usize,
    /// Where a Shift selection starts.
    anchor: usize,
    /// A press on an already selected row: collapse to it on release, unless a drag starts.
    pending_collapse: Option<usize>,
    type_ahead: (String, Option<Instant>),
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    thumb_grab: Option<Pixels>,
}

impl FileList {
    fn new(rows: Vec<Row>, cx: &mut Context<Self>) -> Self {
        Self {
            selected: vec![false; rows.len()],
            selected_count: 0,
            rows,
            focused: 0,
            anchor: 0,
            pending_collapse: None,
            type_ahead: Default::default(),
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            thumb_grab: None,
        }
    }

    fn select_range(&mut self, range: Range<usize>, keep_others: bool) {
        if !keep_others {
            self.selected.fill(false);
        }
        self.selected[range].fill(true);
        self.selected_count = self.selected.iter().filter(|selected| **selected).count();
    }

    fn select_only(&mut self, ix: usize) {
        self.anchor = ix;
        self.focused = ix;
        self.select_range(ix..ix + 1, false);
    }

    fn select_to(&mut self, ix: usize, keep_others: bool) {
        self.focused = ix;
        self.select_range(self.anchor.min(ix)..self.anchor.max(ix) + 1, keep_others);
    }

    fn toggle(&mut self, ix: usize) {
        self.anchor = ix;
        self.focused = ix;
        self.selected[ix] = !self.selected[ix];
        if self.selected[ix] {
            self.selected_count += 1;
        } else {
            self.selected_count -= 1;
        }
    }

    fn reveal_focused(&self, cx: &mut Context<Self>) {
        self.scroll
            .scroll_to_item(self.focused, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn rows_per_page(&self) -> usize {
        let viewport = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((viewport / ROW_HEIGHT) as usize).saturating_sub(1).max(1)
    }

    fn on_move(&mut self, &Move(to, selecting): &Move, _: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        let ix = match to {
            // The first arrow key in a folder selects the first row rather than the second.
            To::Next | To::Previous if self.selected_count == 0 && self.focused == 0 => 0,
            To::Previous => self.focused.saturating_sub(1),
            To::Next => self.focused + 1,
            To::PageUp => self.focused.saturating_sub(self.rows_per_page()),
            To::PageDown => self.focused + self.rows_per_page(),
            To::First => 0,
            To::Last => last,
        }
        .min(last);
        match selecting {
            Selecting::Replace => self.select_only(ix),
            Selecting::Extend => self.select_to(ix, false),
            Selecting::FocusOnly => self.focused = ix,
        }
        self.reveal_focused(cx);
    }

    /// Characters that no binding consumed arrive here with the text they would type.
    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Modifiers {
            control,
            alt,
            platform,
            ..
        } = event.keystroke.modifiers;
        let Some(text) = event.keystroke.key_char.as_ref() else {
            return;
        };
        if control || alt || platform || text.chars().any(char::is_control) {
            return;
        }
        let now = Instant::now();
        let (prefix, last) = &mut self.type_ahead;
        if last.is_none_or(|last| now - last > TYPE_AHEAD_RESET) {
            prefix.clear();
        }
        *last = Some(now);
        prefix.push_str(&text.to_lowercase());

        // Repeating one letter cycles through its matches; a longer prefix refines in place.
        let mut letters = prefix.chars();
        let first = letters.next();
        let (needle, skip) = if letters.all(|letter| Some(letter) == first) {
            (first.map(String::from).unwrap_or_default(), 1)
        } else {
            (prefix.clone(), 0)
        };
        let count = self.rows.len();
        let start = self.focused + if self.selected_count == 0 { 0 } else { skip };
        let found = (0..count)
            .map(|offset| (start + offset) % count)
            .find(|ix| self.rows[*ix].name.to_lowercase().starts_with(&needle));
        if let Some(ix) = found {
            self.select_only(ix);
            self.reveal_focused(cx);
        }
        cx.stop_propagation();
    }

    fn on_row_mouse_down(
        &mut self,
        ix: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.pending_collapse = None;
        let Modifiers { control, shift, .. } = event.modifiers;
        if shift {
            self.select_to(ix, control);
        } else if control {
            self.toggle(ix);
        } else if self.selected[ix] {
            // Leave a multi-selection alone until release, so it can be dragged or right-clicked.
            self.focused = ix;
            self.pending_collapse = (event.button == MouseButton::Left).then_some(ix);
        } else {
            self.select_only(ix);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_row_click(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.pending_collapse.take() {
            self.select_only(ix);
            cx.notify();
        }
        if event.click_count() == 2 {
            self.on_open(&Open, window, cx);
        }
    }

    fn on_open(&mut self, _: &Open, _: &mut Window, _: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.focused) {
            println!("open {}", row.name);
        }
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<impl IntoElement + use<>> {
        let focus_visible =
            self.focus_handle.is_focused(window) && window.last_input_was_keyboard();
        let count = self.rows.len();
        range
            .map(|ix| {
                let row = &self.rows[ix];
                let selected = self.selected[ix];
                div()
                    // An integer id: a formatted string id would allocate for every row.
                    .id(ix)
                    .role(Role::ListItem)
                    .aria_label(row.name.clone())
                    .aria_selected(selected)
                    .aria_position_in_set(ix + 1)
                    .aria_size_of_set(count)
                    .when(ix == self.focused, |el| el.aria_active_descendant())
                    .h(ROW_HEIGHT)
                    .w_full()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if focus_visible && ix == self.focused {
                        rgb(0x1a1a1a)
                    } else {
                        rgba(0x00000000)
                    })
                    .when(selected, |el| el.bg(rgba(0x0067c026)))
                    .hover(move |style| {
                        style.bg(if selected {
                            rgba(0x0067c033)
                        } else {
                            rgba(0x0000000a)
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event, window, cx| {
                            this.on_row_mouse_down(ix, event, window, cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event, window, cx| {
                            this.on_row_mouse_down(ix, event, window, cx)
                        }),
                    )
                    .on_click(cx.listener(Self::on_row_click))
                    .child(cell(NAME, row.name.clone()))
                    .child(cell(MODIFIED, row.modified.clone()))
                    .child(cell(KIND, row.kind.clone()))
                    .child(cell(SIZE, row.size.clone()).text_right())
            })
            .collect()
    }

    fn render_scrollbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let handle = self.scroll.0.borrow().base_handle.clone();
        // Measuring inside `canvas` uses this frame's layout; reading the handle in `render`
        // would lag one frame behind a resize.
        canvas(
            |_, _, _| (),
            move |track, _, window, cx| {
                let viewport = handle.bounds().size.height;
                let hidden = handle.max_offset().y;
                if hidden <= px(0.) {
                    return;
                }
                let thumb_height =
                    (track.size.height * (viewport / (viewport + hidden))).max(px(24.));
                let travel = track.size.height - thumb_height;
                let thumb_top = track.top() + travel * (-handle.offset().y / hidden);
                let thumb = gpui::Bounds::new(
                    point(track.right() - px(9.), thumb_top),
                    gpui::size(px(6.), thumb_height),
                );
                let grabbed = view.read(cx).thumb_grab.is_some();
                window.paint_quad(
                    gpui::fill(thumb, rgba(if grabbed { 0x000000a0 } else { 0x00000070 }))
                        .corner_radii(px(3.)),
                );

                let scroll_to = {
                    let handle = handle.clone();
                    move |thumb_top: Pixels| {
                        let progress = ((thumb_top - track.top()) / travel).clamp(0., 1.);
                        handle.set_offset(point(handle.offset().x, -hidden * progress));
                    }
                };
                window.on_mouse_event({
                    let (view, scroll_to) = (view.clone(), scroll_to.clone());
                    move |event: &MouseDownEvent, phase, _, cx| {
                        if !phase.bubble() || !track.contains(&event.position) {
                            return;
                        }
                        let on_thumb = (thumb.top()..thumb.bottom()).contains(&event.position.y);
                        let grab = if on_thumb {
                            event.position.y - thumb.top()
                        } else {
                            thumb_height / 2.
                        };
                        scroll_to(event.position.y - grab);
                        view.update(cx, |this, cx| {
                            this.thumb_grab = Some(grab);
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                });
                if grabbed {
                    // Window-level listeners keep following the pointer outside the track.
                    window.on_mouse_event({
                        let view = view.clone();
                        move |event: &MouseMoveEvent, phase, _, cx| {
                            if let Some(grab) = view.read(cx).thumb_grab
                                && phase.capture()
                            {
                                scroll_to(event.position.y - grab);
                                cx.notify(view.entity_id());
                                cx.stop_propagation();
                            }
                        }
                    });
                    window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                        view.update(cx, |this, cx| {
                            if this.thumb_grab.take().is_some() {
                                cx.notify();
                            }
                        });
                    });
                }
            },
        )
        .absolute()
        .right_0()
        .top(HEADER_HEIGHT)
        .bottom_0()
        .w(px(12.))
    }
}

fn cell(width: Pixels, text: impl IntoElement) -> gpui::Div {
    div()
        .w(width)
        .flex_none()
        .px_2()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_overflow(TextOverflow::Truncate("…".into()))
        .child(text)
}

impl Focusable for FileList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FileList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            // The focused element carries the list role, so assistive technology follows
            // `aria_active_descendant` to the focused row. `uniform_list` itself takes no role.
            .id("file-list")
            .role(Role::List)
            .aria_label("Files")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::white())
            .text_color(rgb(0x1a1a1a))
            .text_size(px(14.))
            .key_context("FileList")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_move))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.select_range(0..this.rows.len(), false);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleFocused, _, cx| {
                this.toggle(this.focused);
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    // Rows stop propagation, so this is a press on empty space.
                    if !event.modifiers.control && !event.modifiers.shift {
                        this.select_range(0..0, false);
                        cx.notify();
                    }
                }),
            )
            // A sticky header is a sibling above the list, not a list item.
            .child(
                div()
                    .h(HEADER_HEIGHT)
                    .flex_none()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(rgba(0x0000000f))
                    .text_size(px(12.))
                    .child(cell(NAME, "Name"))
                    .child(cell(MODIFIED, "Date modified"))
                    .child(cell(KIND, "Type"))
                    .child(cell(SIZE, "Size").text_right()),
            )
            .child(
                uniform_list("files", self.rows.len(), cx.processor(Self::render_rows))
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0(),
            )
            .child(self.render_scrollbar(cx))
    }
}

fn sample_rows(count: usize) -> Vec<Row> {
    let kinds: [SharedString; 3] = [
        "PDF Document".into(),
        "PNG File".into(),
        "File folder".into(),
    ];
    (0..count)
        .map(|ix| Row {
            name: format!("{} {ix:06}.pdf", ["Invoice", "Report", "Scan"][ix % 3]).into(),
            modified: format!("2026-12-{:02} {:02}:{:02}", ix % 28 + 1, ix % 24, ix % 60).into(),
            kind: kinds[ix % 3].clone(),
            size: format!("{} KB", ix * 37 % 90_000).into(),
        })
        .collect()
}

fn application() -> Application {
    #[cfg(windows)]
    {
        Application::with_platform(std::rc::Rc::new(
            gpui_platform_windows::WindowsPlatform::new(false).expect("start the Windows platform"),
        ))
    }
    #[cfg(not(windows))]
    {
        gpui_platform::application()
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            bind_keys(cx);
            cx.open_window(WindowOptions::default(), |window, cx| {
                let list = cx.new(|cx| FileList::new(sample_rows(100_000), cx));
                window.focus(&list.focus_handle(cx), cx);
                list
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
#[path = "file_list_tests.rs"]
mod tests;
