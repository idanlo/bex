//! The texts and the icon of a row, made once and then only drawn.

use std::{cell::RefCell, rc::Rc};

use bex_core::{dir::Item, entry::Attrs};
use bex_platform::{IconOf, Services};
use gpui::SharedString;

use crate::icons::{IconHandle, Icons};

/// Everything a row shows.
pub(crate) struct Row {
    pub name: SharedString,
    pub modified: SharedString,
    pub type_name: SharedString,
    pub size: SharedString,
    pub icon: IconHandle,
    /// Hidden items are drawn weaker.
    pub hidden: bool,
    /// The automation ids go by position, and the row can be in another one tomorrow.
    ids: RefCell<(usize, RowIds)>,
}

/// The automation ids of a row: `files.row:7` and one for each cell.
#[derive(Clone)]
pub(crate) struct RowIds {
    pub row: SharedString,
    pub name: SharedString,
    pub modified: SharedString,
    pub type_name: SharedString,
    pub size: SharedString,
}

impl RowIds {
    fn new(row: usize) -> Self {
        let id = |cell: &str| SharedString::from(format!("files.row:{row}{cell}"));
        Self {
            row: id(""),
            name: id(".name"),
            modified: id(".modified"),
            type_name: id(".type"),
            size: id(".size"),
        }
    }
}

impl Row {
    pub fn ids(&self, row: usize) -> RowIds {
        let mut ids = self.ids.borrow_mut();
        if ids.0 != row {
            *ids = (row, RowIds::new(row));
        }
        ids.1.clone()
    }

    /// What a screen reader says after the name.
    pub fn description(&self) -> SharedString {
        let mut text = self.type_name.to_string();
        if !self.size.is_empty() {
            text = format!("{text}, {}", self.size);
        }
        if !self.modified.is_empty() {
            text = format!("{text}, modified {}", self.modified);
        }
        text.into()
    }
}

/// How rows are prepared: with what is the same for all of them.
pub(crate) struct Preparing<'a> {
    pub platform: &'a Services,
    pub icons: &'a mut Icons,
    /// Physical pixels of an icon.
    pub icon_size: u32,
    pub show_extensions: bool,
}

impl Preparing<'_> {
    pub fn row(&mut self, item: Item<'_>) -> Rc<Row> {
        let text = |column| text(column, &item, self.platform, self.show_extensions);
        Rc::new(Row {
            name: text("name"),
            modified: text("modified"),
            type_name: text("type"),
            size: text("size"),
            icon: self.icons.get(icon_of(&item), self.icon_size),
            hidden: item.attrs.contains(Attrs::HIDDEN),
            ids: RefCell::new((usize::MAX, RowIds::new(0))),
        })
    }
}

/// What the row of an item says in a column.
pub(crate) fn text(
    column: &str,
    item: &Item<'_>,
    platform: &Services,
    show_extensions: bool,
) -> SharedString {
    let format = &platform.format;
    match column {
        "name" if show_extensions || item.kind.is_container() => {
            item.name.display().into_owned().into()
        }
        "name" => item.name.split_for_rename().0.display().into_owned().into(),
        "modified" if item.modified.is_known() => format.date_time(item.modified).into(),
        "modified" => SharedString::default(),
        "type" => item.file_type.name.clone().into(),
        _ => item
            .size
            .map(|size| format.size(size).into())
            .unwrap_or_default(),
    }
}

/// Which icon an item has. Nothing is looked at for it: that is up to the shell's own thread.
pub(crate) fn icon_of(item: &Item<'_>) -> IconOf {
    IconOf::entry(&item.to_entry(), item.folder.local())
}
