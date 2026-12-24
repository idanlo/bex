//! The texts and the icon of a row, made once and then only drawn.

use std::{cell::RefCell, rc::Rc};

use bex_core::{Location, dir::Item, entry::Attrs};
use bex_platform::{IconOf, Services};
use gpui::SharedString;

use crate::icons::{IconHandle, Icons};

/// Everything a row shows.
pub(crate) struct Row {
    pub name: SharedString,
    pub modified: SharedString,
    pub type_name: SharedString,
    pub size: SharedString,
    /// Of a search result: the folder it is in.
    pub folder: SharedString,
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
    pub folder: SharedString,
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
            folder: id(".folder"),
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
        if !self.folder.is_empty() {
            text = format!("{text}, in {}", self.folder);
        }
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
    /// For search results: the folder that was searched.
    pub within: Option<&'a Location>,
}

impl Preparing<'_> {
    pub fn row(&mut self, item: Item<'_>) -> Rc<Row> {
        let format = &self.platform.format;
        Rc::new(Row {
            name: self.name(&item),
            modified: if item.modified.is_known() {
                format.date_time(item.modified).into()
            } else {
                SharedString::default()
            },
            type_name: item.file_type.name.clone().into(),
            size: item
                .size
                .map(|size| format.size(size).into())
                .unwrap_or_default(),
            folder: self
                .within
                .map(|top| crate::search::folder_text(item.folder, top))
                .unwrap_or_default(),
            icon: self.icons.get(icon_of(&item), self.icon_size),
            hidden: item.attrs.contains(Attrs::HIDDEN),
            ids: RefCell::new((usize::MAX, RowIds::new(0))),
        })
    }

    fn name(&self, item: &Item<'_>) -> SharedString {
        let name = if self.show_extensions || item.kind.is_container() {
            item.name
        } else {
            item.name.split_for_rename().0
        };
        name.display().into_owned().into()
    }
}

/// Which icon an item has. Nothing is looked at for it: that is up to the shell's own thread.
pub(crate) fn icon_of(item: &Item<'_>) -> IconOf {
    IconOf::entry(&item.to_entry(), item.folder.local())
}
