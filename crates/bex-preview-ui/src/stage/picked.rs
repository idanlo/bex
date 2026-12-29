//! The selected row of the preview of a folder or an archive, and the tab behind it.
//!
//! The tree draws the row. What can be done with the item is the business of a tab that nobody sees, which whoever puts Bex
//! together makes from the real list ([`RowTabs`]). It is there only while the keyboard is in the preview: walking through a
//! list makes none, and no command can be about a row that doesn't look selected.

use std::rc::Rc;

use bex_core::{Location, NameRef};
use bex_workbench::{
    OverlayStack, Pane, SelectedItem, TabEvent, TabHandle, Workbench, WorkbenchEvent,
    actions::{ListMove, ListStep, MoveInList, ShowContextMenu},
};
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, InteractiveElement as _, Pixels, Point,
    ScrollStrategy, Stateful, Subscription, WeakEntity, Window, point, px,
};

use super::{Kind, Stage};
use crate::previews::{Place, Previews};

/// Makes and asks the tabs behind the rows of a previewed folder. See [`provide_row_tabs`](crate::provide_row_tabs).
///
/// `tab` is always one that [`make`](Self::make) has given.
pub trait RowTabs {
    /// A tab for the folder that `item` is in, with the item selected once it is found there. Whatever it reads, it reads on
    /// other threads. `changed` is called after every change of it, until the subscription is dropped.
    fn make(
        &self,
        item: &SelectedItem,
        workbench: WeakEntity<Workbench>,
        changed: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Box<dyn TabHandle>, Subscription)>;

    /// Selects another item. False if it is in another folder, and so in another tab.
    fn choose(&self, tab: &dyn TabHandle, item: &SelectedItem, cx: &mut App) -> bool;

    /// Whether what the tab says to be selected is certain. Until then it may still be reading.
    fn is_settled(&self, tab: &dyn TabHandle, cx: &App) -> bool;

    /// How often the content of its folder has changed since it was read.
    fn changes(&self, tab: &dyn TabHandle, cx: &App) -> usize;

    /// Opens the context menu of the selected item at a point of the window, as soon as the item is found. `extended`: Shift
    /// was held.
    fn show_menu(
        &self,
        tab: &dyn TabHandle,
        at: Point<Pixels>,
        by_keyboard: bool,
        extended: bool,
        window: &mut Window,
        cx: &mut App,
    );

    /// Drags the selected item out. The left button is down.
    fn drag(&self, tab: &dyn TabHandle, window: &mut Window, cx: &mut App);

    /// Lets an element answer the commands and keys about the selected item.
    fn keys(&self, tab: &dyn TabHandle, element: Stateful<Div>, cx: &mut App) -> Stateful<Div>;

    /// The item whose name is being edited, and the field to draw in place of the name.
    fn name_editor(&self, tab: &dyn TabHandle, cx: &mut App) -> Option<(Location, AnyElement)>;

    /// Whether a name is being edited or saved.
    fn is_renaming(&self, tab: &dyn TabHandle, cx: &App) -> bool;

    /// The keyboard has gone elsewhere: saves a name that was typed.
    fn let_go(&self, tab: &dyn TabHandle, window: &mut Window, cx: &mut App);
}

/// The tab behind the selected row.
pub(super) struct Behind {
    tab: Box<dyn TabHandle>,
    /// Commands are about it: the keyboard is in the tree, or in a menu that was opened there.
    holds: bool,
    /// [`RowTabs::changes`], when it was looked at last.
    changes: usize,
    _follow: Subscription,
    _focus: [Subscription; 2],
}

/// The row that a key leads to from another one. Left and Right are not among them.
fn target(step: ListStep, from: Option<usize>, last: usize, page: usize) -> usize {
    let Some(from) = from else {
        return if step == ListStep::Last { last } else { 0 };
    };
    match step {
        ListStep::Up => from.saturating_sub(1),
        ListStep::Down => (from + 1).min(last),
        ListStep::PageUp => from.saturating_sub(page),
        ListStep::PageDown => (from + page).min(last),
        ListStep::First => 0,
        ListStep::Last => last,
        ListStep::Left | ListStep::Right => from,
    }
}

impl Stage {
    /// The tab that commands are about while the keyboard is in the tree.
    pub(crate) fn picked_tab(&self) -> Option<Box<dyn TabHandle>> {
        let behind = self.tree.behind.as_ref()?;
        behind.holds.then(|| behind.tab.boxed_clone())
    }

    pub(super) fn picked_focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.tree.behind.as_ref()?.tab.focus_handle(cx))
    }

    /// Whether rows can be selected here. In Quick Look the list behind it keeps the keyboard, so that its arrow keys go on
    /// to the next file, and a second selected row would leave open what Delete is about.
    pub(super) fn picks(&self, cx: &App) -> bool {
        self.place == Place::Pane && Previews::row_tabs(cx).is_some()
    }

    /// Selects a row and gives it the keyboard.
    pub(super) fn pick(&mut self, item: SelectedItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tabs) = Previews::row_tabs(cx).filter(|_| self.place == Place::Pane) else {
            return;
        };
        let chosen = |behind: &Behind, cx: &mut App| tabs.choose(&*behind.tab, &item, cx);
        if !(self.tree.behind.as_ref()).is_some_and(|behind| chosen(behind, cx)) {
            self.rest(window, cx);
            let stage = cx.weak_entity();
            let changed = Rc::new(move |cx: &mut App| {
                stage.update(cx, |stage, cx| stage.behind_changed(cx)).ok();
            });
            let workbench = self.previews.read(cx).workbench();
            let Some((tab, follow)) = tabs.make(&item, workbench, changed, window, cx) else {
                return;
            };
            let focus = tab.focus_handle(cx);
            let entered = cx.on_focus_in(&focus, window, |stage, _, cx| {
                if let Some(behind) = &mut stage.tree.behind {
                    behind.holds = true;
                    stage.commands_changed(cx);
                }
            });
            let left = cx.on_focus_out(&focus, window, |stage, _, window, cx| {
                stage.keyboard_left(window, cx);
            });
            self.tree.behind = Some(Behind {
                changes: tabs.changes(&*tab, cx),
                tab,
                holds: false,
                _follow: follow,
                _focus: [entered, left],
            });
        }
        if let Some(behind) = &mut self.tree.behind {
            behind.holds = true;
            let focus = behind.tab.focus_handle(cx);
            // Not away from a name that is being edited in this very row: the press was on its field.
            window.focus(&focus, cx);
        }
        self.tree.select(Some(item));
        self.commands_changed(cx);
        cx.notify();
    }

    /// The command bar shows what can be done with the selected item, in the preview or in the list.
    fn commands_changed(&self, cx: &mut Context<Self>) {
        let workbench = self.previews.read(cx).workbench();
        cx.defer(move |cx| {
            workbench
                .update(cx, |_, cx| {
                    cx.emit(WorkbenchEvent::ActiveTabUpdated(TabEvent::Commands));
                })
                .ok();
        });
    }

    /// Something is new in the tab behind the selected row: it has found the item, or it was renamed or deleted, and the row
    /// follows. What changed in the folder is not in the preview yet, which is then read again.
    fn behind_changed(&mut self, cx: &mut Context<Self>) {
        let Some(tabs) = Previews::row_tabs(cx) else {
            return;
        };
        let saved = |resting: &mut Behind| !tabs.is_renaming(&*resting.tab, cx);
        let rested = self.resting.take_if(saved).is_some();
        let Some(behind) = &mut self.tree.behind else {
            if rested {
                self.previews.update(cx, Previews::read_again);
            }
            return;
        };
        let changes = tabs.changes(&*behind.tab, cx);
        let mut outdated = std::mem::replace(&mut behind.changes, changes) != changes || rested;
        if !behind.holds && !tabs.is_renaming(&*behind.tab, cx) {
            // The name was saved after the keyboard had left. The tab goes before it has seen the change itself.
            outdated = true;
            self.tree.behind = None;
            self.tree.select(None);
        } else if tabs.is_settled(&*behind.tab, cx) {
            let now = behind.tab.selection(cx).single();
            let place = |item: &Option<SelectedItem>| item.as_ref().map(|it| it.location.clone());
            if place(&now) != place(&self.tree.selected) {
                // It has gone since the preview was made.
                outdated |= now.is_none();
                self.tree.select(now);
                self.tree.shows_selected = true;
            }
        }
        if outdated {
            self.previews.update(cx, Previews::read_again);
        }
        self.commands_changed(cx);
        cx.notify();
    }

    fn keyboard_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focus) = self.picked_focus(cx) else {
            return;
        };
        // The window is not in front any more, or a menu or a question has the keyboard and will give it back.
        if focus.contains_focused(window, cx) || OverlayStack::has_keyboard(window, cx) {
            return;
        }
        self.unpick(window, cx);
    }

    /// Selects nothing any more. A name that is still being saved keeps its field, in case the name is refused.
    pub(super) fn unpick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(tabs), Some(behind)) = (Previews::row_tabs(cx), &mut self.tree.behind) else {
            return;
        };
        behind.holds = false;
        tabs.let_go(&*behind.tab, window, cx);
        if !tabs.is_renaming(&*behind.tab, cx) {
            self.tree.behind = None;
            self.tree.select(None);
        }
        self.commands_changed(cx);
        cx.notify();
    }

    /// Another folder's tab comes, or another item is previewed. A name that was typed is still saved.
    pub(super) fn rest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(tabs), Some(mut behind)) = (Previews::row_tabs(cx), self.tree.behind.take())
        else {
            return;
        };
        self.tree.select(None);
        if !tabs.is_renaming(&*behind.tab, cx) {
            return;
        }
        behind.holds = false;
        let tab = behind.tab.boxed_clone();
        self.resting = Some(behind);
        // This can be in the middle of drawing.
        window.defer(cx, move |window, cx| tabs.let_go(&*tab, window, cx));
    }

    /// The pane is off the screen: nothing in it is selected, and no folder is watched for it.
    pub(super) fn forget_picked_if_hidden(&mut self, cx: &mut Context<Self>) {
        if self.tree.behind.is_some() && !self.previews.read(cx).is_visible(self.place) {
            self.tree.behind = None;
            self.tree.select(None);
            self.commands_changed(cx);
        }
    }

    /// A press beside the rows: the list has the keyboard again.
    pub(super) fn press_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        if self.tree.behind.is_some()
            && let Some(workbench) = Workbench::of(window, cx)
        {
            self.unpick(window, cx);
            workbench.update(cx, |workbench, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            });
        }
    }

    /// A key that moves through the rows. Returns whether there are rows to go through.
    pub(crate) fn step_row(
        &mut self,
        step: ListStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.kind() != Kind::Tree || !self.picks(cx) {
            return false;
        }
        let Some(last) = self.tree.rows.len().checked_sub(1) else {
            return false;
        };
        let from = self.tree.selected_row();
        let height = self.area.bounds().size.height;
        let page = (height / bex_ui::ActiveTheme::theme(&**cx).sizes.row_height).floor() as usize;
        let to = match (step, from) {
            (ListStep::Left | ListStep::Right, None) => return true,
            (ListStep::Left, Some(row)) => match self.tree.is_open(row) {
                true => return self.toggle_row(row, cx),
                false => self.tree.row_around(row).unwrap_or(row),
            },
            (ListStep::Right, Some(row)) if self.tree.is_open(row) => (row + 1).min(last),
            (ListStep::Right, Some(row)) if self.tree.can_expand(row) => {
                return self.toggle_row(row, cx);
            }
            (ListStep::Right, Some(row)) => row,
            _ => target(step, from, last, page.saturating_sub(1).max(1)),
        };
        // An item whose place isn't certain can't be selected, and is passed over.
        let is_up = from.is_some_and(|from| to < from) || step == ListStep::Last;
        let mut on_the_way: Box<dyn Iterator<Item = usize>> = match is_up {
            true => Box::new((0..=to).rev()),
            false => Box::new(to..=last),
        };
        if let Some((row, item)) =
            on_the_way.find_map(|row| self.tree.item_at(row).map(|item| (row, item)))
        {
            self.pick(item, window, cx);
            self.tree
                .scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        true
    }

    fn toggle_row(&mut self, row: usize, cx: &mut Context<Self>) -> bool {
        self.tree.toggle(row);
        cx.notify();
        true
    }

    /// The right button came up on the selected row.
    pub(super) fn show_menu(
        &self,
        at: Point<Pixels>,
        by_keyboard: bool,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some(tabs), Some(behind)) = (Previews::row_tabs(cx), &self.tree.behind) {
            tabs.show_menu(&*behind.tab, at, by_keyboard, extended, window, cx);
        }
    }

    /// Starts to drag the selected item. False while the tab behind it hasn't found it yet.
    pub(super) fn drag_picked(
        &self,
        item: &SelectedItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(tabs), Some(behind)) = (Previews::row_tabs(cx), &self.tree.behind) else {
            return false;
        };
        let found = behind.tab.selection(cx).single();
        let is_it = found.is_some_and(|found| found.location == item.location);
        if !is_it || !tabs.is_settled(&*behind.tab, cx) {
            return false;
        }
        let tab = behind.tab.boxed_clone();
        window.defer(cx, move |window, cx| tabs.drag(&*tab, window, cx));
        true
    }

    /// What is drawn in place of the name in the selected row.
    pub(super) fn name_editor(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let behind = self.tree.behind.as_ref()?;
        if self.tree.selected_row() != Some(row) {
            return None;
        }
        let (at, field) = Previews::row_tabs(cx)?.name_editor(&*behind.tab, cx)?;
        (at == self.tree.selected.as_ref()?.location).then_some(field)
    }

    /// Lets the tree answer what the list answers, while a row is selected.
    pub(super) fn with_keys(&self, tree: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let (Some(tabs), Some(behind)) = (Previews::row_tabs(cx), &self.tree.behind) else {
            return tree;
        };
        tabs.keys(&*behind.tab, tree, cx)
            .key_context(bex_workbench::context::FILE_LIST)
            .track_focus(&behind.tab.focus_handle(cx))
            .on_action(cx.listener(|stage, action: &MoveInList, window, cx| {
                // One row is selected at a time, so Shift adds nothing.
                if matches!(action.how, ListMove::Select | ListMove::Extend) {
                    stage.step_row(action.to, window, cx);
                }
            }))
            .on_action(cx.listener(|stage, _: &ShowContextMenu, window, cx| {
                let bounds = stage.tree.scroll.0.borrow().base_handle.bounds();
                let height = bex_ui::ActiveTheme::theme(&**cx).sizes.row_height;
                let row = stage.tree.selected_row().map(|row| {
                    let offset = stage.tree.scroll.0.borrow().base_handle.offset().y;
                    bounds.top() + super::tree::PADDING + offset + height * (row + 1) as f32
                });
                let y = row.unwrap_or(bounds.top());
                let y = y.clamp(bounds.top(), bounds.bottom().max(bounds.top()));
                stage.show_menu(point(bounds.left() + px(36.), y), true, false, window, cx);
            }))
    }
}

/// Whether the name in a row can be the one of an item. The row has it as text.
pub(super) fn is_named(row: &str, name: NameRef<'_>) -> bool {
    row.as_bytes() == name.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_leads_to_a_row() {
        let to = |step, from| target(step, from, 9, 4);
        assert_eq!(to(ListStep::Down, None), 0);
        assert_eq!(to(ListStep::Last, None), 9);
        assert_eq!(to(ListStep::Down, Some(3)), 4);
        assert_eq!(to(ListStep::Down, Some(9)), 9);
        assert_eq!(to(ListStep::Up, Some(0)), 0);
        assert_eq!(to(ListStep::PageDown, Some(3)), 7);
        assert_eq!(to(ListStep::PageDown, Some(8)), 9);
        assert_eq!(to(ListStep::PageUp, Some(3)), 0);
        assert_eq!(to(ListStep::First, Some(5)), 0);
    }
}
