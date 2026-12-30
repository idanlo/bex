//! The keyboard in the list: moving, selecting, and finding a name by typing it.

use std::time::{Duration, Instant};

use bex_core::dir::{Selection, Snapshot};
use bex_workbench::actions::{ListMove, ListStep, MoveInList};
use gpui::{Context, KeyDownEvent, Pixels, ScrollStrategy, Task, Window, point, px};

use crate::{listing::Listing, tab::FilesTab};

/// After this long without a letter, typing starts over.
const TYPING_ENDS: Duration = Duration::from_millis(1000);
/// How far Left and Right scroll a list whose columns don't fit.
const SIDEWAYS: Pixels = px(48.);

/// What was typed to find a name.
#[derive(Default)]
pub(crate) struct TypeAhead {
    text: String,
    last: Option<Instant>,
    /// The letters of the focused name that are marked.
    pub matched: usize,
    /// Takes the mark away.
    ends: Option<Task<()>>,
}

impl TypeAhead {
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Whether typing goes on, so that a space belongs to it.
    pub fn is_live(&self, now: Instant) -> bool {
        !self.text.is_empty() && self.last.is_some_and(|last| now - last < TYPING_ENDS)
    }

    /// Takes one more letter and finds the row it leads to. `focus` is where the keyboard is; `fresh` when that item
    /// has not been chosen by anybody.
    /// `find` looks for the first name with a start, from a row on and then from the top.
    pub fn add(
        &mut self,
        typed: &str,
        now: Instant,
        focus: Option<usize>,
        fresh: bool,
        find: impl FnOnce(&str, usize) -> Option<usize>,
    ) -> Option<usize> {
        if !self.is_live(now) {
            self.text.clear();
        }
        self.last = Some(now);
        self.text.push_str(&typed.to_lowercase());
        // Only one letter so far, however often: it goes on to the next item that starts with it. As soon as another
        // one follows, all of them are the start of a name, so that `11` cycles and `110` finds `1100.txt`.
        let first = self.text.chars().next();
        let one_letter = self.text.chars().all(|letter| Some(letter) == first);
        let wanted = match first {
            Some(letter) if one_letter => &self.text[..letter.len_utf8()],
            _ => &self.text,
        };
        let start = focus.map_or(0, |focus| focus + usize::from(one_letter && !fresh));
        let found = find(wanted, start);
        if found.is_some() {
            self.matched = wanted.chars().count();
        }
        found
    }
}

/// The rows that are completely visible, the last one included.
pub(crate) fn visible_rows(listing: &Listing) -> (usize, usize) {
    let (first, last) = visible_lines(listing);
    let per_line = listing.lines.per_line;
    (first * per_line, last * per_line + per_line - 1)
}

/// The same for lines, of which each is a row in Details.
fn visible_lines(listing: &Listing) -> (usize, usize) {
    let row_height = listing.lines.height;
    let state = listing.scroll.0.borrow();
    let scrolled = -state.base_handle.offset().y;
    let height = state.last_item_size.map_or(px(0.), |size| size.item.height);
    let first = ((scrolled / row_height) - 0.01).ceil().max(0.) as usize;
    let end = (((scrolled + height) / row_height) + 0.01).floor().max(0.) as usize;
    (first, end.saturating_sub(1).max(first))
}

/// The row a key leads to. `None` when it leads nowhere.
fn target(step: ListStep, listing: &Listing) -> Option<usize> {
    let last = listing.snapshot.len().checked_sub(1)?;
    let Some(focus) = listing.selection.focused_row(&listing.snapshot) else {
        return Some(if step == ListStep::Last { last } else { 0 });
    };
    let per_line = listing.lines.per_line;
    let (first_visible, last_visible) = visible_lines(listing);
    let page = (last_visible - first_visible).max(1);
    let line = focus / per_line;
    let last_line = last / per_line;
    // The item above or below in another line. The last line may end before it gets there.
    let in_line = |line: usize| (line * per_line + focus % per_line).min(last);
    Some(match step {
        // The first press chooses what the keyboard is on already.
        ListStep::Up | ListStep::Down | ListStep::Left | ListStep::Right if listing.fresh => focus,
        ListStep::Up if line == 0 => focus,
        ListStep::Up => in_line(line - 1),
        ListStep::Down if line == last_line => focus,
        ListStep::Down => in_line(line + 1),
        // In Details these scroll sideways, see `move_in_list`.
        ListStep::Left => focus.saturating_sub(1),
        ListStep::Right => (focus + 1).min(last),
        ListStep::First => 0,
        ListStep::Last => last,
        ListStep::PageDown if line >= first_visible && line < last_visible => {
            in_line(last_visible.min(last_line))
        }
        ListStep::PageDown if line == last_line => last,
        ListStep::PageDown => in_line((line + page).min(last_line)),
        ListStep::PageUp if line > first_visible && line <= last_visible => in_line(first_visible),
        ListStep::PageUp if line == 0 => 0,
        ListStep::PageUp => in_line(line.saturating_sub(page)),
    })
}

impl FilesTab {
    pub(crate) fn move_in_list(
        &mut self,
        action: &MoveInList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.listing.is_none() {
            return self.page_move(action, window, cx);
        }
        self.typed.forget();
        let Some(listing) = self.ready() else {
            return;
        };
        let is_sideways = matches!(action.to, ListStep::Left | ListStep::Right);
        if is_sideways && listing.lines.cells.is_none() {
            let handle = listing.scroll.0.borrow().base_handle.clone();
            let step = if action.to == ListStep::Left {
                SIDEWAYS
            } else {
                -SIDEWAYS
            };
            let hidden = handle.max_offset().x;
            let across = (handle.offset().x + step).clamp(-hidden.max(px(0.)), px(0.));
            handle.set_offset(point(across, handle.offset().y));
            return cx.notify();
        }
        let Some(row) = target(action.to, listing) else {
            return;
        };
        self.change_selection(cx, |selection, snapshot| match action.how {
            ListMove::Select => selection.select(snapshot, row),
            ListMove::Extend => selection.extend_to(snapshot, row),
            ListMove::FocusOnly => selection.focus_row(snapshot, row),
            ListMove::AddRange => selection.add_range_to(snapshot, row),
        });
        self.show_row(row);
    }

    /// Scrolls just as far as it takes to see a row.
    pub(crate) fn show_row(&self, row: usize) {
        if let Some(listing) = &self.listing {
            listing.scroll_to_row(row, ScrollStrategy::Nearest);
        }
    }

    /// Scrolls to the focused item with the next frame, in which the list is less high. One that is out of sight now stays
    /// there.
    pub(crate) fn keep_focused_in_view(&mut self, cx: &mut Context<Self>) {
        let Some(listing) = &self.listing else {
            return self.keep_focused_thing_in_view(cx);
        };
        let Some(row) = listing.selection.focused_row(&listing.snapshot) else {
            return;
        };
        let handle = listing.scroll.0.borrow().base_handle.clone();
        let top = listing.lines.top_of(row) + handle.offset().y;
        if top + listing.lines.height > px(0.) && top < handle.bounds().size.height {
            self.show_row(row);
        }
    }

    /// Ctrl+Space.
    pub(crate) fn toggle_focused(&mut self, cx: &mut Context<Self>) {
        self.typed.forget();
        self.on_focused(cx, Selection::toggle);
    }

    fn on_focused(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Selection, &Snapshot, usize),
    ) {
        self.change_selection(cx, |selection, snapshot| {
            if let Some(row) = selection.focused_row(snapshot) {
                change(selection, snapshot, row);
            }
        });
    }

    /// Space. Returns whether that was all: the item it was pressed on is selected now, or it was a letter of a name.
    /// Otherwise it asks for Quick Look.
    pub(crate) fn space(&mut self, cx: &mut Context<Self>) -> bool {
        if self.typed.is_live(cx.background_executor().now()) {
            self.type_letter(" ", cx);
            return true;
        }
        let Some(listing) = self.ready() else {
            return self.listing.is_some(); // the page decides for itself
        };
        match listing.selection.focus() {
            Some(focus) if !listing.selection.contains(focus) => {
                self.on_focused(cx, Selection::add);
                true
            }
            Some(_) => false,
            None => true,
        }
    }

    pub(crate) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming.is_some() {
            return; // letters belong to the name
        }
        self.second_click = None;
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref() else {
            return;
        };
        if typed.is_empty() || typed.chars().any(char::is_control) {
            return;
        }
        cx.stop_propagation();
        self.type_letter(typed, cx);
    }

    fn type_letter(&mut self, typed: &str, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self.listing.is_none() {
            return self.type_on_page(typed, cx);
        }
        let Some(listing) = self.listing.as_ref().filter(|_| self.old.is_none()) else {
            return;
        };
        let focus = listing.selection.focused_row(&listing.snapshot);
        let (snapshot, fresh) = (listing.snapshot.clone(), listing.fresh);
        let find = |text: &str, start| snapshot.find_prefix(text, start);
        let found = self.typed.add(typed, now, focus, fresh, find);
        self.typed.ends = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_ENDS).await;
            this.update(cx, |tab, cx| {
                tab.typed.forget();
                cx.notify();
            })
            .ok();
        }));
        if let Some(row) = found {
            self.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
            self.show_row(row);
        }
    }

    /// Ctrl+A.
    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.change_selection(cx, |selection, snapshot| selection.select_all(snapshot));
    }

    pub(crate) fn select_none(&mut self, cx: &mut Context<Self>) {
        self.change_selection(cx, |selection, _| selection.clear());
    }

    pub(crate) fn invert_selection(&mut self, cx: &mut Context<Self>) {
        self.change_selection(cx, |selection, snapshot| selection.invert(snapshot));
    }
}
