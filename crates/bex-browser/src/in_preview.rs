//! The list behind an item that the preview of a folder shows.
//!
//! The preview draws its own rows. Once a person presses one, a [`FilesTab`] in no tab strip opens the folder that the item
//! is in and selects it. So the menu, the commands, a rename and what comes after a delete are those of a list, and there
//! is one of each in Bex. Only what it opens goes to the current tab.
//!
//! Nothing is guessed from the name in the preview: until this list has found the item itself, no command has anything to
//! work on.

use bex_core::{
    Location,
    dir::{LoadState, Sort, SortBy, ViewOptions},
};
use bex_settings::FolderView;
use bex_workbench::{OpenIn, SelectedItem, TabItem as _, TabRequest, Workbench};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement, IntoElement as _,
    Pixels, Point, Styled as _, WeakEntity, Window,
};

use crate::{
    KIND,
    listing::{Kept, Listing},
    tab::FilesTab,
};

/// What only a list behind the preview has.
#[derive(Default)]
pub(crate) struct Behind {
    /// Counts the changes of the folder since it was read, for the preview to be read again.
    changes: usize,
    /// What the rows looked like the last time, once all of them were there.
    rows: Option<u64>,
    /// A menu that was asked for before the item was found.
    menu: Option<Menu>,
}

#[derive(Clone, Copy)]
struct Menu {
    at: Point<Pixels>,
    by_keyboard: bool,
    /// Windows' own, with everything in it: Shift was held.
    extended: bool,
}

/// Everything in the folder, as the preview shows hidden items too, and in its order: what is selected after a delete is
/// then the next row there.
pub(crate) fn options() -> ViewOptions {
    ViewOptions {
        sort: Sort::new(SortBy::Name),
        group: None,
        filter: String::new(),
        show_hidden: true,
        show_protected: true,
    }
}

pub(crate) fn view() -> FolderView {
    FolderView {
        sort: options().sort,
        ..FolderView::default()
    }
}

fn hash(listing: &Listing) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    let snapshot = &listing.snapshot;
    for item in snapshot.rows(0..snapshot.len()) {
        item.name.as_bytes().hash(&mut hasher);
        (item.size, item.kind.is_container()).hash(&mut hasher);
    }
    hasher.finish()
}

impl FilesTab {
    /// The list of the folder that an item of the preview is in, with the item selected as soon as it is found. `None` for
    /// what is in no folder. It reads on threads of its own, as every list.
    pub fn behind(
        item: &SelectedItem,
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let folder = item.location.parent()?;
        if matches!(folder, Location::Home | Location::ThisPc) {
            return None;
        }
        let request = TabRequest::new(KIND)
            .location(folder)
            .select(item.location.file_name());
        Some(cx.new(|cx| {
            let mut tab = Self::new(&request, workbench, window, cx);
            tab.behind = Some(Behind::default());
            tab.set_active(true, window, cx);
            tab
        }))
    }

    /// Selects another item of the folder. Returns false for an item that is in another one.
    pub fn choose_item(&mut self, item: &SelectedItem, cx: &mut Context<Self>) -> bool {
        let (Some(folder), Some(name)) = (item.location.parent(), item.location.file_name()) else {
            return false;
        };
        if !folder.is_same(self.place()) {
            return false;
        }
        if let Some(behind) = &mut self.behind {
            behind.menu = None;
        }
        let row = self.ready().and_then(|listing| {
            let row = listing.snapshot.find(name.as_ref())?;
            // Not the one whose name has other capitals: that is another item.
            (listing.snapshot.row(row)?.name == name.as_ref()).then_some(row)
        });
        self.change_selection(cx, |selection, snapshot| match row {
            Some(row) => selection.select(snapshot, row),
            None => selection.clear(),
        });
        if row.is_none()
            && let Some(listing) = self.listing.as_mut().filter(|it| !it.is_finished())
        {
            listing.restore = Some(Kept::select(name));
        }
        cx.notify();
        true
    }

    /// [`choose_item`](Self::choose_item), and scrolls to it: the preview's player went on to the next sound.
    pub fn go_to_item(&mut self, item: &SelectedItem, cx: &mut Context<Self>) -> bool {
        let chosen = self.choose_item(item, cx);
        let row = self
            .ready()
            .and_then(|listing| listing.selection.focused_row(&listing.snapshot));
        if let Some(row) = row.filter(|_| chosen) {
            self.show_row(row);
        }
        chosen
    }

    /// Whether what is selected here is certain: the folder was read as far as it will be, or the item was found before.
    pub fn is_settled(&self) -> bool {
        self.ready()
            .is_some_and(|listing| listing.is_finished() || !listing.selection.is_empty())
    }

    /// How often the content of the folder has changed since it was read.
    pub fn changes(&self) -> usize {
        self.behind.as_ref().map_or(0, |behind| behind.changes)
    }

    /// Whether a name is being typed or saved.
    pub fn is_renaming(&self) -> bool {
        self.renaming.is_some()
    }

    /// The item whose name is being edited, and the field for it. The field is drawn in place of the name, inside of the
    /// element that has the [`keys`](Self::keys).
    pub fn name_editor(&self, cx: &Context<Self>) -> Option<(Location, AnyElement)> {
        let renaming = self.renaming.as_ref()?;
        let field = crate::list::name_field(renaming, cx)
            .flex_1()
            .into_any_element();
        Some((renaming.place().clone(), field))
    }

    /// Opens the context menu of the selected item, or Windows' own if `extended`. It waits for the item to be found, and
    /// is forgotten when something else is chosen by then.
    pub fn show_item_menu(
        &mut self,
        at: Point<Pixels>,
        by_keyboard: bool,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = Menu {
            at,
            by_keyboard,
            extended,
        };
        if self.is_settled() {
            self.show_menu_now(menu, window, cx);
        } else if let Some(behind) = &mut self.behind {
            behind.menu = Some(menu);
        }
    }

    fn show_menu_now(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection(cx).is_empty() {
            return; // the item has gone meanwhile, and this is no menu for the folder
        }
        self.menu_at = menu.at;
        if menu.extended && self.place().local().is_some() {
            self.show_more_options(true, window, cx);
        } else {
            self.open_menu(menu.by_keyboard, window, cx);
        }
    }

    /// Drags the selected item out. False while it isn't found. The button is down.
    pub fn drag_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_settled() || self.selection(cx).is_empty() {
            return false;
        }
        self.drag_files(window, cx);
        true
    }

    /// Lets an element answer the commands that are about the selected item. It needs the context
    /// [`FILE_LIST`](bex_workbench::context::FILE_LIST) and the focus handle of this tab.
    pub fn keys<E: InteractiveElement>(&self, element: E, cx: &Context<Self>) -> E {
        self.item_actions(element, cx)
    }

    /// The keyboard has gone elsewhere for good: a name that was typed is saved, and a menu isn't wanted any more.
    pub fn let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(behind) = &mut self.behind {
            behind.menu = None;
        }
        self.save_typed_name(window, cx);
    }

    /// New rows have arrived.
    pub(crate) fn arrived_behind(&mut self, cx: &mut Context<Self>) {
        let settled = self.is_settled();
        let Some(listing) = self.ready() else {
            return;
        };
        let complete = !matches!(
            listing.snapshot.state(),
            LoadState::Loading | LoadState::Refreshing
        );
        let rows = complete.then(|| hash(listing));
        let Some(behind) = &mut self.behind else {
            return;
        };
        if let Some(rows) = rows
            && behind.rows.replace(rows).is_some_and(|was| was != rows)
        {
            behind.changes += 1;
        }
        if settled && let Some(menu) = behind.menu.take() {
            self.in_window(cx, move |tab, window, cx| {
                tab.show_menu_now(menu, window, cx);
            });
        }
    }

    /// The tab that opens what this list can't show itself, which is in no tab strip.
    pub(crate) fn in_front(&self, cx: &App) -> Option<Entity<Self>> {
        let workbench = self.workbench.upgrade()?;
        let view = workbench.read(cx).active_tab()?.view();
        view.downcast::<Self>().ok()
    }

    /// Goes to a place in the current tab, and gives that the keyboard.
    pub(crate) fn go_in_front(
        &self,
        location: Location,
        select: Option<bex_core::Name>,
        cx: &mut Context<Self>,
    ) {
        self.in_window(cx, |tab, window, cx| {
            tab.workbench
                .update(cx, |workbench, cx| {
                    workbench.open_location(location, select, OpenIn::Here, window, cx);
                    workbench.focus_pane(bex_workbench::Pane::Content, window, cx);
                })
                .ok();
        });
    }
}
