//! One tab stop for a whole bar, with the arrow keys moving inside it.

use gpui::{App, FocusHandle, SharedString, Window};

/// Keeps track of which item of a bar the keyboard is on.
///
/// Windows makes each toolbar, tab strip and tree one stop for the Tab key and moves inside it with the arrows.
/// The view that draws the bar owns a `Roving`, tells it in every render which items can be used, and gives each
/// item its handle:
///
/// ```ignore
/// self.roving.set_items(["toolbar.back", "toolbar.up"], window, cx);
/// IconButton::new("toolbar.back", IconName::Back, "Back")
///     .when_some(self.roving.handle("toolbar.back"), |button, handle| button.track_focus(&handle))
/// ```
///
/// The view binds the arrow keys to [`Roving::step`] and hands its pane's focus on with [`Roving::focus`].
///
/// A bar in which one item is selected, such as a tab strip or a tree, also calls [`Roving::rest_on`] after `set_items`
/// in every render. The Tab key then arrives at the selected item, as it does in Windows, and not at the first one or at
/// the one the arrows left last.
#[derive(Default)]
pub struct Roving {
    items: Vec<(SharedString, FocusHandle)>,
    current: usize,
}

impl Roving {
    /// A bar without items.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells which items can be reached, in reading order. Leave disabled ones out.
    ///
    /// Items keep their handle as long as they stay in the list. If the one with the focus leaves it, because
    /// pressing it disabled it, its neighbour takes over instead of the keyboard falling out of the bar.
    pub fn set_items<S: Into<SharedString>>(
        &mut self,
        ids: impl IntoIterator<Item = S>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut old = std::mem::take(&mut self.items);
        let focused = old
            .iter()
            .position(|(_, handle)| handle.is_focused(window))
            .map(|index| old[index].0.clone());
        let current = focused
            .clone()
            .or_else(|| old.get(self.current).map(|(id, _)| id.clone()));
        for id in ids {
            let id = id.into();
            let handle = match old.iter().position(|(other, _)| *other == id) {
                Some(index) => old.swap_remove(index).1,
                None => cx.focus_handle(),
            };
            self.items.push((id, handle));
        }
        let position = current
            .as_ref()
            .and_then(|current| self.items.iter().position(|(id, _)| id == current));
        match position {
            Some(position) => self.current = position,
            None => {
                self.current = self.current.min(self.items.len().saturating_sub(1));
                if focused.is_some()
                    && let Some((_, handle)) = self.items.get(self.current)
                {
                    let handle = handle.clone();
                    window.defer(cx, move |window, cx| window.focus(&handle, cx));
                }
            }
        }
    }

    /// The focus handle of an item, or `None` when it cannot be reached now.
    ///
    /// Only the current item is a stop for the Tab key.
    pub fn handle(&self, id: &str) -> Option<FocusHandle> {
        let index = self.items.iter().position(|(other, _)| other == id)?;
        Some(
            self.items[index]
                .1
                .clone()
                .tab_index(0)
                .tab_stop(index == self.current),
        )
    }

    /// Puts the keyboard on the current item. Returns `false` when there is none.
    pub fn focus(&self, window: &mut Window, cx: &mut App) -> bool {
        match self.items.get(self.current) {
            Some((_, handle)) => {
                window.focus(handle, cx);
                true
            }
            None => false,
        }
    }

    /// The item that the Tab key goes to. When the keyboard is in the bar, it is on this one.
    pub fn current(&self) -> Option<&SharedString> {
        self.items.get(self.current).map(|(id, _)| id)
    }

    /// Makes `id` the current item without moving the focus.
    pub fn set_current(&mut self, id: &str) {
        if let Some(index) = self.items.iter().position(|(other, _)| other == id) {
            self.current = index;
        }
    }

    /// Makes the selected item the stop for the Tab key, unless the keyboard is inside the bar right now.
    pub fn rest_on(&mut self, selected: &str, window: &Window) {
        if !self.contains_focus(window) {
            self.set_current(selected);
        }
    }

    /// Moves the focus by `delta` items and stops at both ends.
    pub fn step(&mut self, delta: isize, window: &mut Window, cx: &mut App) {
        if self.items.is_empty() {
            return;
        }
        self.current = self
            .current
            .saturating_add_signed(delta)
            .min(self.items.len() - 1);
        self.focus(window, cx);
    }

    /// The id of the item that has the focus.
    pub fn focused_id(&self, window: &Window) -> Option<SharedString> {
        self.items
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(id, _)| id.clone())
    }

    /// Whether any item has the focus.
    pub fn contains_focus(&self, window: &Window) -> bool {
        self.focused_id(window).is_some()
    }
}
