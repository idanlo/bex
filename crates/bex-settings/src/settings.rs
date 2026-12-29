//! What the Settings page shows.

use bex_core::location::Location;
use serde::{Deserialize, Serialize};

use crate::{Document, Place};

/// Every option of the Settings page (ux-spec.md, section 18), with its default. In `settings.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Light, dark, or as Windows is set.
    pub theme: Theme,
    /// What is behind the tabs and the navigation pane.
    pub window_background: WindowBackground,
    /// Height of a row in Details.
    pub row_height: RowHeight,
    /// Whether anything moves.
    pub animation: Animation,

    /// Where the tabs are.
    pub tab_position: TabPosition,
    /// Show names on tabs down the side, not only icons.
    pub side_tab_names: bool,

    /// Show file name extensions. On, unlike in Windows, because hiding them helps malware look like documents.
    pub show_extensions: bool,
    /// Show hidden items.
    pub show_hidden: bool,
    /// Show protected system files.
    pub show_protected: bool,
    /// Count the sizes of folders in view.
    pub folder_sizes: bool,
    /// Ask before moving items to the recycle bin. Deleting permanently always asks.
    pub confirm_recycle: bool,
    /// Show the folders that are pinned in File Explorer among the pinned ones.
    pub explorer_pins: bool,
    /// Show the bookmarks of Clover there too, on a PC that has Clover.
    pub clover_bookmarks: bool,

    /// What a new tab shows.
    pub new_tab: NewTab,
    /// Reopen the tabs from last time.
    pub reopen_tabs: bool,
    /// Whether the person has answered the offer to open Bex with Win+E. Windows keeps the setting itself.
    pub win_e_offer: WinEOffer,

    /// The preview pane is open.
    pub preview_pane: bool,
    /// Bex has opened the preview pane by itself, or need not: see [`open_preview_once`](Self::open_preview_once). A file
    /// in which this is missing is from before 0.1.4, so missing doesn't mean the default here.
    #[serde(default)]
    pub preview_pane_opened_once: bool,
    /// The details of a file are shown below its preview. The button in the pane changes it, and no row of the page does.
    pub preview_details: bool,
    /// Larger files are not previewed.
    pub preview_limit: PreviewLimit,

    /// Show S3 in the navigation pane, and offer it for new tabs. The saved locations stay when it is off.
    pub show_s3: bool,
    /// What happens when Windows refuses the certificate of an S3 server that Bex doesn't know yet.
    pub unknown_certificate: UnknownCertificate,
    /// Fetch the certificate of an issuer that an S3 server leaves out, from the address in the server's own one.
    pub fetch_certificates: bool,
    /// Look for a newer Bex once a day. Only a build that was given an address to ask obeys it.
    pub updates: bool,

    /// The shell of a new terminal tab, by the name that the terminal gives it. `None`: the first one found.
    pub default_shell: Option<String>,
    /// Text size in the terminal, in pixels at 100%.
    pub terminal_text_size: u8,
    /// Warn before several lines are pasted into a terminal.
    pub confirm_paste_lines: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            window_background: WindowBackground::Automatic,
            row_height: RowHeight::Default,
            animation: Animation::System,
            tab_position: TabPosition::Top,
            side_tab_names: true,
            show_extensions: true,
            show_hidden: false,
            show_protected: false,
            folder_sizes: true,
            confirm_recycle: false,
            explorer_pins: true,
            clover_bookmarks: true,
            new_tab: NewTab::Home,
            reopen_tabs: true,
            win_e_offer: WinEOffer::NotYet,
            preview_pane: true,
            preview_pane_opened_once: true,
            preview_details: false,
            preview_limit: PreviewLimit::Mb128,
            show_s3: true,
            unknown_certificate: UnknownCertificate::Remember,
            fetch_certificates: true,
            updates: true,
            default_shell: None,
            terminal_text_size: 13,
            confirm_paste_lines: true,
        }
    }
}

impl Settings {
    /// Opens the preview pane for those whose settings are from before 0.1.4. There it was closed at first, and the file
    /// says so although hardly anybody chose it. Once: who closes it after that keeps it closed.
    pub fn open_preview_once(&mut self) {
        if !std::mem::replace(&mut self.preview_pane_opened_once, true) {
            self.preview_pane = true;
        }
    }
}

impl Document for Settings {
    const FILE: &'static str = "settings.json";
    const JOINS: bool = true;
}

/// What became of the offer to open Bex with Win+E: the card at the first start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WinEOffer {
    /// Nobody has answered it, which is also what a file says that knows no such offer.
    #[default]
    NotYet,
    /// "Not now", when `bex.exe` was where Win+E can't always start it. It asks once more from a better place.
    BadPlace,
    /// It never asks again.
    Answered,
}

/// What happens when Windows refuses the certificate of an S3 server that Bex doesn't know yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnknownCertificate {
    /// The first one of a server is remembered and accepted, and from then on nothing else.
    #[default]
    Remember,
    /// A person looks at each one and decides.
    Ask,
    /// None is accepted, also none that was before.
    Refuse,
}

/// Light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    /// As Windows is set.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

/// What is behind the tabs and the navigation pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowBackground {
    /// Mica where Windows draws it, and a plain colour everywhere else.
    #[default]
    Automatic,
    /// Always a plain colour. For a PC where Windows says it draws Mica and doesn't.
    Solid,
}

/// Height of a row in Details.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RowHeight {
    /// 28 pixels.
    #[default]
    Default,
    /// 24 pixels.
    Compact,
    /// 32 pixels.
    Comfortable,
}

impl RowHeight {
    /// Pixels at 100%.
    pub fn pixels(self) -> f32 {
        match self {
            Self::Default => 28.0,
            Self::Compact => 24.0,
            Self::Comfortable => 32.0,
        }
    }
}

/// Whether anything moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Animation {
    /// As Windows is set.
    #[default]
    System,
    /// Nothing moves.
    Off,
}

/// Where the tabs are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TabPosition {
    /// Along the top.
    #[default]
    Top,
    /// Down the side.
    Side,
}

/// What a new tab shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NewTab {
    /// Home.
    #[default]
    Home,
    /// This PC.
    ThisPc,
    /// Always the same folder.
    Folder(Place),
    /// The folder of the current tab.
    SameAsCurrent,
}

impl NewTab {
    /// The place to open, given that of the current tab.
    pub fn location(&self, current: &Location) -> Location {
        match self {
            Self::Home => Location::Home,
            Self::ThisPc => Location::ThisPc,
            Self::Folder(place) => place.0.clone(),
            Self::SameAsCurrent => current.clone(),
        }
    }
}

/// Up to which size files are previewed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewLimit {
    /// 20 MB.
    Mb20,
    /// 128 MB. Up to 0.1.5 the default was 100 MB, and whoever has that in the file never chose another.
    #[default]
    #[serde(alias = "mb100")]
    Mb128,
    /// 1 GB.
    Gb1,
    /// Any size.
    None,
}

impl PreviewLimit {
    /// The largest size to preview, if there is a limit.
    pub fn bytes(self) -> Option<u64> {
        match self {
            Self::Mb20 => Some(20 << 20),
            Self::Mb128 => Some(128 << 20),
            Self::Gb1 => Some(1 << 30),
            Self::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DataFolder;

    #[test]
    fn the_file_is_readable_and_comes_back() {
        let folder = Location::parse(r"D:\work").unwrap();
        let settings = Settings {
            new_tab: NewTab::Folder(folder.clone().into()),
            theme: Theme::Dark,
            ..Default::default()
        };
        let text = serde_json::to_string_pretty(&settings).unwrap();
        assert!(
            text.contains(r#""theme": "dark""#) && text.contains(r#""preview_limit": "mb128""#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
        assert_eq!(settings.new_tab.location(&Location::Home), folder);
        assert_eq!(NewTab::SameAsCurrent.location(&folder), folder);
    }

    #[test]
    fn an_empty_file_means_defaults() {
        let mut settings = serde_json::from_str::<Settings>("{}").unwrap();
        assert!(!settings.preview_pane_opened_once, "it could be an old one");
        settings.open_preview_once();
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn the_details_below_a_preview_are_off_until_somebody_wants_them() {
        // As 0.1.6 wrote it.
        let old =
            r#"{"preview_pane": true, "preview_pane_opened_once": true, "preview_limit": "mb128"}"#;
        assert!(
            !serde_json::from_str::<Settings>(old)
                .unwrap()
                .preview_details
        );
        let on = Settings {
            preview_details: true,
            ..Settings::default()
        };
        let text = serde_json::to_string(&on).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), on);
    }

    #[test]
    fn every_preview_limit_is_written_and_read() {
        for (limit, word, bytes) in [
            (PreviewLimit::Mb20, "mb20", Some(20 << 20)),
            (PreviewLimit::Mb128, "mb128", Some(128 << 20)),
            (PreviewLimit::Gb1, "gb1", Some(1 << 30)),
            (PreviewLimit::None, "none", None),
        ] {
            assert_eq!(serde_json::to_value(limit).unwrap(), word);
            assert_eq!(
                serde_json::from_value::<PreviewLimit>(word.into()).unwrap(),
                limit
            );
            assert_eq!(limit.bytes(), bytes);
        }
    }

    #[test]
    fn the_preview_limit_of_0_1_5_is_the_new_default() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        let aside = folder.path().join("settings.corrupt.json");
        let expected = Settings {
            theme: Theme::Dark,
            ..Default::default()
        };
        let as_0_1_5 = serde_json::to_string_pretty(&expected)
            .unwrap()
            .replace("mb128", "mb100");
        assert!(as_0_1_5.contains("mb100"));

        std::fs::write(&file, &as_0_1_5).unwrap();
        let data = DataFolder::at(folder.path());
        let store = data.store::<Settings>();
        assert_eq!(*store.get(), expected);
        // A file with a value that makes no sense is copied aside. This one is a good one.
        assert!(!aside.exists());
        store.update(|settings| settings.show_hidden = true);
        store.flush();
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(
            written.contains("mb128") && !written.contains("mb100"),
            "{written}"
        );
        drop(store);

        // What no Bex has ever written costs only itself.
        std::fs::write(&file, as_0_1_5.replace("mb100", "mb7")).unwrap();
        assert_eq!(*data.store::<Settings>().get(), expected);
    }

    /// Up to 0.1.8 there was a switch for previews of Office files.
    #[test]
    fn a_setting_that_is_gone_disturbs_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        for old in ["false", "true"] {
            let text = format!(r#"{{ "theme": "dark", "preview_office": {old} }}"#);
            std::fs::write(&file, text).unwrap();
            let store = DataFolder::at(folder.path()).store::<Settings>();
            assert_eq!(store.get().theme, Theme::Dark);
            assert!(store.get().show_s3, "it is newer than this file");
            assert!(!folder.path().join("settings.corrupt.json").exists());
            store.update(|settings| settings.show_hidden = true);
            store.flush();
            assert!(
                !std::fs::read_to_string(&file)
                    .unwrap()
                    .contains("preview_office")
            );
        }
    }

    #[test]
    fn the_offer_has_the_words_of_the_specification() {
        for (offer, word) in [
            (WinEOffer::NotYet, "not-yet"),
            (WinEOffer::BadPlace, "bad-place"),
            (WinEOffer::Answered, "answered"),
        ] {
            let text = format!(r#"{{ "win_e_offer": "{word}" }}"#);
            let settings: Settings = serde_json::from_str(&text).unwrap();
            assert_eq!(settings.win_e_offer, offer);
            assert!(serde_json::to_string(&settings).unwrap().contains(word));
        }
    }
}
