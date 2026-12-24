//! How each folder is shown.

use bex_core::{
    dir::{Sort, SortBy},
    location::Location,
};
use serde::{Deserialize, Serialize};

use crate::{Document, store::skip_bad};

/// The view of every folder that was changed, in `folders.json`. The 2,000 that were changed last are kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderViews {
    /// Oldest change first.
    #[serde(deserialize_with = "skip_bad")]
    folders: Vec<Saved>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    /// [`Location::folder_key`].
    folder: String,
    #[serde(flatten)]
    view: FolderView,
}

impl Document for FolderViews {
    const FILE: &'static str = "folders.json";
    const READABLE: bool = false;
}

/// How a folder is shown. `Default` is a folder nobody has touched: Details, by name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderView {
    /// Details, icons and so on.
    pub mode: ViewMode,
    /// The order of the rows.
    #[serde(with = "SavedSort")]
    pub sort: Sort,
    /// Rows under headers by this column.
    #[serde(with = "saved_group")]
    pub group: Option<SortBy>,
    /// Columns of Details in order, with the name first. Empty: the usual ones.
    pub columns: Vec<Column>,
}

/// A column of Details.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// `name`, `modified`, `type`, `size`, `created`, `attributes`, `dimensions`, `length`: as in automation names.
    pub id: String,
    /// Pixels while Windows' text size is 100%. 0: nobody has set it. The name then takes the room the others leave, and
    /// the others have their usual width.
    pub width: f32,
}

/// The views of ux-spec.md, section 9.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewMode {
    /// One row per item, with columns.
    #[default]
    Details,
    /// Names in columns.
    List,
    /// An icon with name, type and size beside it.
    Tiles,
    /// Icons with the name below.
    MediumIcons,
    /// Larger ones.
    LargeIcons,
    /// The largest.
    ExtraLargeIcons,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Sort")]
struct SavedSort {
    #[serde(with = "SavedSortBy")]
    by: SortBy,
    descending: bool,
    folders_first: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SortBy", rename_all = "kebab-case")]
enum SavedSortBy {
    Name,
    Modified,
    Created,
    Size,
    Type,
    Arrival,
    Folder,
    StorageClass,
}

mod saved_group {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Wrapped(#[serde(with = "SavedSortBy")] SortBy);

    pub fn serialize<S: Serializer>(group: &Option<SortBy>, to: S) -> Result<S::Ok, S::Error> {
        group.map(Wrapped).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<SortBy>, D::Error> {
        Ok(Option::<Wrapped>::deserialize(from)?.map(|w| w.0))
    }
}

impl FolderViews {
    /// How many folders are remembered.
    pub const MOST: usize = 2000;

    /// How a folder is shown, if that was ever changed. Spelling doesn't matter: `c:\USERS` is `C:\Users`.
    pub fn get(&self, folder: &Location) -> Option<&FolderView> {
        let key = folder.folder_key();
        self.folders
            .iter()
            .rev()
            .find(|saved| saved.folder == key)
            .map(|saved| &saved.view)
    }

    /// Remembers how a folder is shown. `None` forgets it, so that it follows the default again.
    pub fn set(&mut self, folder: &Location, view: Option<FolderView>) {
        let key = folder.folder_key();
        self.folders.retain(|saved| saved.folder != key);
        self.folders
            .extend(view.map(|view| Saved { folder: key, view }));
        let extra = self.folders.len().saturating_sub(Self::MOST);
        self.folders.drain(..extra);
    }

    /// How many folders are remembered now.
    pub fn len(&self) -> usize {
        self.folders.len()
    }

    /// Whether no folder is remembered.
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Location {
        Location::parse(text).unwrap()
    }

    #[test]
    fn by_folder_in_any_spelling() {
        let mut views = FolderViews::default();
        let view = FolderView {
            mode: ViewMode::LargeIcons,
            sort: Sort::new(SortBy::Modified),
            group: Some(SortBy::Modified),
            columns: vec![Column {
                id: "size".into(),
                width: 90.0,
            }],
        };
        views.set(&at(r"C:\Users\Me"), Some(view.clone()));
        assert_eq!(views.get(&at(r"c:\users\me\")), Some(&view));
        assert_eq!(views.get(&at(r"C:\Users")), None);

        let text = serde_json::to_string(&views).unwrap();
        assert!(
            text.contains(r#""mode":"large-icons","sort":{"by":"modified","descending":true"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<FolderViews>(&text).unwrap(), views);

        views.set(&at(r"C:\USERS\me"), None);
        assert!(views.is_empty());
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let mut views = FolderViews::default();
        (0..2100).for_each(|i| views.set(&at(&format!(r"C:\{i}")), Some(FolderView::default())));
        assert_eq!(views.len(), 2000);
        assert!(views.get(&at(r"C:\99")).is_none() && views.get(&at(r"C:\100")).is_some());
    }
}
