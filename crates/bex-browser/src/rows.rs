//! The texts and the icon of a row, made once and then only drawn.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use bex_core::{
    Location,
    dir::Item,
    entry::{Attrs, Kind},
    path::LocalPath,
};
use bex_platform::{IconOf, Services};
use bex_ui::NameLine;
use gpui::{Pixels, SharedString};

use crate::{
    icons::{IconHandle, Icons},
    pictures::Wanted,
};

/// Everything a row shows.
pub(crate) struct Row {
    pub name: SharedString,
    pub modified: SharedString,
    pub type_name: SharedString,
    pub size: SharedString,
    /// Of a search result: the folder it is in.
    pub folder: SharedString,
    pub icon: IconHandle,
    /// What the file itself may look like, in the icon views.
    pub picture: Option<Rc<Wanted>>,
    /// Hidden items are drawn weaker.
    pub hidden: bool,
    /// The automation id goes by position, and the item can be in another row tomorrow.
    id: RefCell<Option<(usize, SharedString)>>,
    /// The name below a picture, for one width and text size.
    name_lines: RefCell<Option<NameFor>>,
}

/// The lines of a name, and the width and text size they were made for.
type NameFor = (Pixels, f32, Rc<[NameLine]>);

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

    /// The name as it is drawn in a cell with so much room for it. `make` works it out once.
    pub fn name_lines(
        &self,
        width: Pixels,
        text_scale: f32,
        make: impl FnOnce() -> Vec<NameLine>,
    ) -> Rc<[NameLine]> {
        match &mut *self.name_lines.borrow_mut() {
            Some((for_width, for_scale, lines))
                if (*for_width, *for_scale) == (width, text_scale) =>
            {
                lines.clone()
            }
            lines => lines.insert((width, text_scale, make().into())).2.clone(),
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
    /// The letters of network drives, once they are known.
    pub network_drives: Option<&'a [char]>,
    /// Physical pixels of an icon.
    pub icon_size: u32,
    /// For the icon views: what a file looks like by itself comes from [`Pictures`](crate::pictures::Pictures).
    pub in_grid: bool,
    pub show_extensions: bool,
    /// For search results: the folder that was searched.
    pub within: Option<&'a Location>,
}

/// Whether a folder is on another computer. While nobody knows which letters are, every one may be: a question to a server
/// can't be taken back, and what turns out to be on this computer is made up for by `FilesTab::prepare`.
pub(crate) fn is_far(folder: &LocalPath, network_drives: Option<&[char]>) -> bool {
    let is_network = |letter| network_drives.is_none_or(|letters| letters.contains(&letter));
    folder.is_unc() || folder.drive_letter().is_some_and(is_network)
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
        let own = icon_of(&item);
        let picture = self.in_grid.then(|| wanted(&item, &own)).flatten();
        let icon = match own {
            IconOf::Item(_) if self.in_grid => match item.kind.is_container() {
                true => IconOf::Folder,
                false => IconOf::Extension(extension_of(&item)),
            },
            own => own,
        };
        let far = (item.folder.local()).is_some_and(|folder| is_far(folder, self.network_drives));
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
            picture,
            hidden: item.attrs.contains(Attrs::HIDDEN),
            id: RefCell::default(),
            name_lines: RefCell::default(),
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

fn extension_of(item: &Item<'_>) -> Arc<str> {
    let extension = String::from_utf8_lossy(item.name.extension()).to_lowercase();
    extension.into()
}

/// What there may be to see of an item besides the icon of its type: an icon of its own, or a thumbnail. Only of what is
/// on a disk or a share: for S3 and archives the file would have to be fetched.
fn wanted(item: &Item<'_>, own: &IconOf) -> Option<Rc<Wanted>> {
    // Where these lead may be anywhere.
    let elsewhere = Attrs::LINK | Attrs::JUNCTION | Attrs::APP_ALIAS;
    let path = match own {
        IconOf::Item(path) => path.clone(),
        _ if item.kind != Kind::File || item.size == Some(0) => return None,
        _ if item.attrs.intersects(elsewhere) => return None,
        _ => item.folder.local()?.join(&item.name.to_name())?,
    };
    Some(Rc::new(Wanted {
        path,
        modified: item.modified,
        bytes: item.size,
        extension: extension_of(item),
        is_icon: matches!(own, IconOf::Item(_)),
    }))
}

/// Which icon an item has. Nothing is looked at for it: that is up to the shell's own thread.
pub(crate) fn icon_of(item: &Item<'_>) -> IconOf {
    IconOf::entry(&item.to_entry(), item.folder.local())
}
