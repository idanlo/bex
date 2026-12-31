//! How each folder is shown.

use std::ops::RangeInclusive;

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
    /// How large the icons are, where that is not the size of `mode`: Ctrl and the wheel go in small steps. 0: it is.
    /// A Bex that doesn't know it shows the size of `mode`. Ask [`icons`](Self::icons), which heeds both.
    #[serde(skip_serializing_if = "is_zero")]
    pub icon_size: u32,
    /// The order of the rows.
    #[serde(with = "SavedSort")]
    pub sort: Sort,
    /// Rows under headers by this column.
    #[serde(with = "saved_group")]
    pub group: Option<SortBy>,
    /// The groups are in the other direction than usual, see [`group_descending`](Self::group_descending).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub group_reversed: bool,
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

fn is_zero(number: &u32) -> bool {
    *number == 0
}

impl ViewMode {
    /// How large the icons of a view are. `None` for Details, and for the views that Bex doesn't have.
    fn icons(self) -> Option<u32> {
        match self {
            Self::Details | Self::List | Self::Tiles => None,
            Self::MediumIcons => Some(48),
            Self::LargeIcons => Some(96),
            Self::ExtraLargeIcons => Some(256),
        }
    }
}

impl FolderView {
    /// The smallest and the largest icons, in pixels while Windows' display scale is 100%.
    pub const ICONS: RangeInclusive<u32> = 48..=256;
    /// How much larger they get with one step.
    pub const ICON_STEP: u32 = 16;

    /// Whether the last group comes first. As in File Explorer, that is usual for dates and sizes: Today is on top, and
    /// names and types go from A to Z.
    pub fn group_descending(&self) -> bool {
        self.group.is_some_and(|by| Sort::new(by).descending) != self.group_reversed
    }

    /// How large the icons are, or `None` for Details.
    pub fn icons(&self) -> Option<u32> {
        let usual = self.mode.icons()?;
        // The file can say anything.
        let size = match self.icon_size {
            0 => usual,
            size => size.clamp(*Self::ICONS.start(), *Self::ICONS.end()),
        };
        Some(size - size % Self::ICON_STEP)
    }

    /// Which entry of the View menu it is: one of the three sizes, or Details.
    pub fn menu_mode(&self) -> ViewMode {
        let mut view = Self::default();
        view.set_icons(self.icons());
        view.mode
    }

    /// Shows icons of this size, or Details. The mode is the largest one of the menu that is not larger.
    pub fn set_icons(&mut self, size: Option<u32>) {
        self.icon_size = 0;
        self.mode = match size {
            None => ViewMode::Details,
            Some(..96) => ViewMode::MediumIcons,
            Some(96..256) => ViewMode::LargeIcons,
            Some(256..) => ViewMode::ExtraLargeIcons,
        };
        if size != self.mode.icons() {
            self.icon_size = size.unwrap_or_default();
        }
    }

    /// Makes the icons so many steps larger, or smaller when negative. Below the smallest icons is Details.
    pub fn zoom(&mut self, steps: i32) {
        let (least, most) = (*Self::ICONS.start() as i32, *Self::ICONS.end() as i32);
        let step = Self::ICON_STEP as i32;
        let now = self.icons().map_or(least - step, |size| size as i32);
        let size = now.saturating_add(steps.saturating_mul(step)).min(most);
        self.set_icons((size >= least).then_some(size as u32));
    }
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
            icon_size: 0,
            sort: Sort::new(SortBy::Modified),
            group: Some(SortBy::Modified),
            group_reversed: false,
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
    fn groups_have_a_usual_direction() {
        let descending = |group, group_reversed| {
            let view = FolderView {
                group,
                group_reversed,
                ..FolderView::default()
            };
            let text = serde_json::to_string(&view).unwrap();
            assert_eq!(text.contains("group_reversed"), group_reversed, "{text}");
            assert_eq!(serde_json::from_str::<FolderView>(&text).unwrap(), view);
            view.group_descending()
        };
        assert!(descending(Some(SortBy::Modified), false) && descending(Some(SortBy::Size), false));
        assert!(!descending(Some(SortBy::Name), false) && !descending(Some(SortBy::Type), false));
        assert!(!descending(Some(SortBy::Modified), true) && descending(Some(SortBy::Name), true));
    }

    #[test]
    fn icons_grow_in_steps_and_details_is_below_the_smallest() {
        let mut view = FolderView::default();
        assert_eq!(view.icons(), None);
        view.zoom(-1);
        assert_eq!(view, FolderView::default());
        let mut sizes = Vec::new();
        while view.icons() != Some(256) {
            view.zoom(1);
            sizes.push(view.icons().expect("icons"));
        }
        assert_eq!(sizes, (3..=16).map(|step| step * 16).collect::<Vec<_>>());
        view.zoom(5);
        assert_eq!(
            (view.icons(), view.mode),
            (Some(256), ViewMode::ExtraLargeIcons)
        );
        view.zoom(-1);
        assert_eq!((view.icons(), view.mode), (Some(240), ViewMode::LargeIcons));
        view.zoom(-100);
        assert_eq!(view, FolderView::default());
    }

    #[test]
    fn the_size_of_icons_is_kept_and_older_files_have_none() {
        let mut view = FolderView::default();
        view.set_icons(Some(96));
        let text = serde_json::to_string(&view).unwrap();
        assert!(!text.contains("icon_size"), "{text}");
        view.set_icons(Some(64));
        let text = serde_json::to_string(&view).unwrap();
        assert!(
            text.contains(r#""mode":"medium-icons","icon_size":64"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<FolderView>(&text).unwrap(), view);

        let old = r#"{"folders":[{"folder":"C:\\A","mode":"large-icons"},{"folder":"C:\\B","mode":"tiles"},
            {"folder":"C:\\C","mode":"medium-icons","icon_size":70000},{"folder":"C:\\D","mode":"medium-icons","icon_size":77}]}"#;
        let views: FolderViews = serde_json::from_str(old).unwrap();
        let icons: Vec<_> = views
            .folders
            .iter()
            .map(|saved| saved.view.icons())
            .collect();
        assert_eq!(icons, [Some(96), None, Some(256), Some(64)]);
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let mut views = FolderViews::default();
        (0..2100).for_each(|i| views.set(&at(&format!(r"C:\{i}")), Some(FolderView::default())));
        assert_eq!(views.len(), 2000);
        assert!(views.get(&at(r"C:\99")).is_none() && views.get(&at(r"C:\100")).is_some());
    }
}
