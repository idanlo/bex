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
    /// The automation id goes by position, and the item can be in another row tomorrow.
    id: RefCell<Option<(usize, SharedString)>>,
}

impl Row {
    /// `files.row:7`.
    pub fn id(&self, row: usize) -> SharedString {
        match &mut *self.id.borrow_mut() {
            Some((made_for, id)) if *made_for == row => id.clone(),
            id => {
                let made = SharedString::from(format!("files.row:{row}"));
                id.insert((row, made)).1.clone()
            }
        }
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
    /// The letters of network drives.
    pub network_drives: &'a [char],
    /// Physical pixels of an icon.
    pub icon_size: u32,
    pub show_extensions: bool,
    /// For search results: the folder that was searched.
    pub within: Option<&'a Location>,
}

impl Preparing<'_> {
    pub fn row(&mut self, item: Item<'_>) -> Rc<Row> {
        let text = |column| {
            text(
                column,
                &item,
                self.platform,
                self.show_extensions,
                self.within,
            )
        };
        let far = item.folder.local().is_some_and(|folder| {
            let drive = folder.drive_letter();
            folder.is_unc() || drive.is_some_and(|letter| self.network_drives.contains(&letter))
        });
        let icon = icon_of(&item);
        let icon = match far {
            true => self.icons.get_later(icon, self.icon_size),
            false => self.icons.get(icon, self.icon_size),
        };
        Rc::new(Row {
            name: text("name"),
            modified: text("modified"),
            type_name: text("type"),
            size: text("size"),
            folder: text("folder"),
            icon,
            hidden: item.attrs.contains(Attrs::HIDDEN),
            id: RefCell::default(),
        })
    }
}

/// What the row of an item says in a column. `within`: for search results, the folder that was searched.
pub(crate) fn text(
    column: &str,
    item: &Item<'_>,
    platform: &Services,
    show_extensions: bool,
    within: Option<&Location>,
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
        "folder" => within
            .map(|top| crate::search::folder_text(item.folder, top))
            .unwrap_or_default(),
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
