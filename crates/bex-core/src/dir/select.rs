//! Selection, focus and anchor.

use std::cell::Cell;

use super::{
    entries::Slot,
    snapshot::{Item, Snapshot},
};

/// What is selected in a list, which item has the focus, and where ranges start. See ux-spec.md, section 3.
///
/// Belongs to the UI and changes at once, on the main thread. It holds [`Slot`]s, so sorting, filtering and arriving
/// rows can't disturb it. When a newer snapshot is shown, call [`follow`](Self::follow) to drop what was removed.
///
/// Items that a filter hides stay selected and come back with it. Commands act on
/// [`selected_rows`](Self::selected_rows), which leaves them out: nobody should delete what they can't see.
///
/// Methods that take a row ignore rows that don't exist.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    bits: Vec<u64>,
    count: usize,
    anchor: Option<Slot>,
    focus: Option<Slot>,
    /// While the focused item isn't shown: the one that stands where it would be.
    stand_in: Option<Slot>,
    /// Goes up with every change.
    revision: u64,
    summary: Cell<Option<(SummaryOf, SelectionSummary)>>,
}

/// What a remembered summary was made from: this revision of the selection, with this snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SummaryOf {
    revision: u64,
    snapshot: usize,
    sequence: u64,
}

/// Numbers for the status bar: "3 items selected, 1.86 GB".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionSummary {
    /// Selected files.
    pub files: usize,
    /// Selected folders, drives and so on.
    pub folders: usize,
    /// The sum of all known sizes.
    pub bytes: u64,
    /// Whether every size is known. If not, show the sum as "1.86 GB+".
    pub complete: bool,
}

impl Selection {
    /// Nothing selected, nothing focused.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an item is selected.
    pub fn contains(&self, slot: Slot) -> bool {
        self.bits
            .get(slot.index() / 64)
            .is_some_and(|word| word >> (slot.0 % 64) & 1 == 1)
    }

    /// Number of selected items, **including ones the filter hides**. What commands act on, and what the status bar
    /// counts, is [`selected_rows`](Self::selected_rows) and [`summary`](Self::summary).
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The item the keyboard is on. It can be focused without being selected.
    pub fn focus(&self) -> Option<Slot> {
        self.focus
    }

    /// The row the keyboard is on, for the next arrow key: that of the focused item, or of the one that stands where
    /// it would be while a filter hides it.
    pub fn focused_row(&self, snapshot: &Snapshot) -> Option<usize> {
        [self.focus, self.stand_in]
            .into_iter()
            .flatten()
            .find_map(|slot| snapshot.row_of(slot))
    }

    /// The item where ranges start.
    pub fn anchor(&self) -> Option<Slot> {
        self.anchor
    }

    /// Click, arrow key, type-ahead: selects only this row, and moves focus and anchor there.
    pub fn select(&mut self, snapshot: &Snapshot, row: usize) {
        if let Some(slot) = snapshot.slot(row) {
            self.clear();
            self.set(slot, true);
            self.move_to(slot);
            self.anchor = Some(slot);
        }
    }

    /// Ctrl+click and Ctrl+Space: selects or deselects this row, and moves focus and anchor there.
    pub fn toggle(&mut self, snapshot: &Snapshot, row: usize) {
        if let Some(slot) = snapshot.slot(row) {
            self.set(slot, !self.contains(slot));
            self.move_to(slot);
            self.anchor = Some(slot);
        }
    }

    /// Space on an item that isn't selected: adds this row, and moves focus and anchor there.
    pub fn add(&mut self, snapshot: &Snapshot, row: usize) {
        if let Some(slot) = snapshot.slot(row) {
            self.set(slot, true);
            self.move_to(slot);
            self.anchor = Some(slot);
        }
    }

    /// Shift+click and Shift+arrow: selects only the range from the anchor to this row. The anchor stays.
    pub fn extend_to(&mut self, snapshot: &Snapshot, row: usize) {
        self.clear();
        self.add_range_to(snapshot, row);
    }

    /// Ctrl+Shift+click and Ctrl+Shift+arrow: adds the range from the anchor to this row. The anchor stays.
    pub fn add_range_to(&mut self, snapshot: &Snapshot, row: usize) {
        let Some(slot) = snapshot.slot(row) else {
            return;
        };
        // Without an anchor in view, the range starts at the focus, and without that at the top.
        let from = self
            .anchor
            .and_then(|anchor| snapshot.row_of(anchor))
            .or_else(|| self.focused_row(snapshot))
            .unwrap_or(0);
        for &slot in &snapshot.slots()[from.min(row)..=from.max(row)] {
            self.set(slot, true);
        }
        if self
            .anchor
            .is_none_or(|anchor| snapshot.row_of(anchor).is_none())
        {
            self.anchor = snapshot.slot(from);
        }
        self.move_to(slot);
    }

    /// Ctrl+arrow, right-click on a selected item: moves only the focus.
    pub fn focus_row(&mut self, snapshot: &Snapshot, row: usize) {
        if let Some(slot) = snapshot.slot(row) {
            self.move_to(slot);
        }
    }

    /// Ctrl+A: selects every row. Focus and anchor stay.
    pub fn select_all(&mut self, snapshot: &Snapshot) {
        self.set_rows(snapshot, 0..snapshot.len(), true);
    }

    /// "Invert selection". Focus and anchor stay.
    pub fn invert(&mut self, snapshot: &Snapshot) {
        for &slot in snapshot.slots() {
            self.set(slot, !self.contains(slot));
        }
    }

    /// Selects or deselects a range of rows, and moves nothing: for the selection rectangle and group headers.
    pub fn set_rows(&mut self, snapshot: &Snapshot, rows: std::ops::Range<usize>, selected: bool) {
        let end = rows.end.min(snapshot.len());
        for &slot in &snapshot.slots()[rows.start.min(end)..end] {
            self.set(slot, selected);
        }
    }

    /// Click on empty space: selects nothing. Focus and anchor stay.
    pub fn clear(&mut self) {
        self.bits.clear();
        self.count = 0;
        self.revision += 1;
    }

    /// The selected rows that are shown, from the top down.
    pub fn selected_rows<'a>(&'a self, snapshot: &'a Snapshot) -> impl Iterator<Item = Item<'a>> {
        let rows = if self.is_empty() {
            0..0
        } else {
            0..snapshot.len()
        };
        snapshot.slots()[rows]
            .iter()
            .filter(|&&slot| self.contains(slot))
            .filter_map(|&slot| snapshot.item(slot))
    }

    /// Numbers for the status bar, for the selected rows that are shown. Counted once per change and then remembered,
    /// so it can be asked for in every frame.
    pub fn summary(&self, snapshot: &Snapshot) -> SelectionSummary {
        let of = SummaryOf {
            revision: self.revision,
            snapshot: std::ptr::from_ref(snapshot).addr(),
            sequence: snapshot.sequence(),
        };
        if let Some((known, summary)) = self.summary.get()
            && known == of
        {
            return summary;
        }
        let summary = self.add_up(snapshot);
        self.summary.set(Some((of, summary)));
        summary
    }

    fn add_up(&self, snapshot: &Snapshot) -> SelectionSummary {
        let mut sum = SelectionSummary {
            complete: true,
            ..Default::default()
        };
        if self.is_empty() {
            return sum;
        }
        // Looks at two columns only: building whole rows for half a million items takes longer than a frame.
        for &slot in snapshot.slots().iter().filter(|&&s| self.contains(s)) {
            if snapshot.entries.kind(slot).is_container() {
                sum.folders += 1
            } else {
                sum.files += 1
            }
            let size = snapshot.entries.size(slot);
            sum.bytes = sum.bytes.saturating_add(size.unwrap_or(0));
            sum.complete &= size.is_some();
        }
        sum
    }

    /// Call when `now` replaces `earlier` on screen.
    ///
    /// Removed items leave the selection. If the focused one was removed, the one that took its place gets the focus;
    /// if the whole selection was removed with it, the one that took the place of the first of them. If the anchor was
    /// removed, the focus takes over. Items that a filter hides keep everything.
    ///
    /// Nothing gets selected here: files can disappear on their own, and the next `Del` must not hit a file nobody
    /// chose. After a delete that the person asked for, select [`Snapshot::after_delete`].
    pub fn follow(&mut self, earlier: &Snapshot, now: &Snapshot) {
        let with_selection = self.focus.is_some_and(|focus| self.contains(focus));
        let mut gone = Vec::new();
        for word in 0..self.bits.len() {
            let mut left = self.bits[word];
            while left != 0 {
                let slot = Slot(word as u32 * 64 + left.trailing_zeros());
                left &= left - 1;
                if now.item(slot).is_none() {
                    self.set(slot, false);
                    gone.push(slot);
                }
            }
        }
        if let Some(focus) = self.focus
            && now.item(focus).is_none()
        {
            if !with_selection {
                gone = vec![focus];
            }
            let row = now
                .after_delete(earlier, &gone)
                .or_else(|| now.follow(earlier, self.stand_in?));
            (self.focus, self.stand_in) = (row.and_then(|row| now.slot(row)), None);
        }
        self.stand_in = match self.focus {
            Some(focus) if now.row_of(focus).is_none() => {
                let was = self.stand_in.unwrap_or(focus);
                let row = now.follow(earlier, was);
                Some(row.and_then(|row| now.slot(row)).unwrap_or(was))
            }
            _ => None,
        };
        if self.anchor.is_some_and(|anchor| now.item(anchor).is_none()) {
            self.anchor = self.focus;
        }
    }

    fn move_to(&mut self, slot: Slot) {
        self.focus = Some(slot);
        self.stand_in = None;
    }

    fn set(&mut self, slot: Slot, selected: bool) {
        if self.contains(slot) == selected {
            return;
        }
        self.revision += 1;
        let word = slot.index() / 64;
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        self.bits[word] ^= 1 << (slot.0 % 64);
        if selected {
            self.count += 1
        } else {
            self.count -= 1
        }
    }
}
