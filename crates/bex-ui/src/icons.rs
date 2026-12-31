//! Glyphs of Segoe Fluent Icons, and the element that draws an icon.
//!
//! Commands use these glyphs; files, folders and drives use the real shell icon, which arrives as an image.
//! [`Icon`] draws either, so a control does not care which one it was given.

use std::sync::Arc;

use gpui::{
    App, Hsla, ImageSource, IntoElement, ObjectFit, ParentElement as _, Pixels, RenderImage,
    RenderOnce, SharedString, Styled as _, StyledImage as _, Window, div, img, px,
};

use crate::{ActiveTheme as _, metrics, typography::Fonts};

macro_rules! icons {
    ($($(#[$doc:meta])* $name:ident = $code:literal, $glyph_name:literal;)*) => {
        /// A glyph by what it means in Bex, not by its code.
        ///
        /// The table is `docs/design/design-language.md` section 7. Add a glyph there first, then here.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum IconName {
            $($(#[$doc])* $name,)*
        }

        impl IconName {
            /// Every glyph, for the gallery and the tests.
            pub const ALL: &[IconName] = &[$(IconName::$name,)*];

            /// The character in Segoe Fluent Icons.
            pub const fn glyph(self) -> char {
                match self { $(IconName::$name => $code,)* }
            }

            /// Microsoft's name for the glyph, to look it up in the Character Map or in their list.
            pub const fn glyph_name(self) -> &'static str {
                match self { $(IconName::$name => $glyph_name,)* }
            }
        }
    };
}

icons! {
    /// Back.
    Back = '\u{E72B}', "Back";
    /// Forward.
    Forward = '\u{E72A}', "Forward";
    /// Up one level.
    Up = '\u{E74A}', "Up";
    /// Refresh, Rescan.
    Refresh = '\u{E72C}', "Refresh";
    /// Search box.
    Search = '\u{E721}', "Search";
    /// Breadcrumb separator, submenu, collapsed node.
    ChevronRight = '\u{E974}', "ChevronRightMed";
    /// The start of a strip that scrolls.
    ChevronLeft = '\u{E973}', "ChevronLeftMed";
    /// Dropdown, expanded node.
    ChevronDown = '\u{E972}', "ChevronDownMed";
    /// Sort ascending.
    ChevronUp = '\u{E971}', "ChevronUpMed";
    /// New tab, New, Add S3 location.
    Add = '\u{E710}', "Add";
    /// Close window, close tab, dismiss.
    Close = '\u{E8BB}', "ChromeClose";
    /// Minimize.
    Minimize = '\u{E921}', "ChromeMinimize";
    /// Maximize.
    Maximize = '\u{E922}', "ChromeMaximize";
    /// Restore down.
    Restore = '\u{E923}', "ChromeRestore";
    /// See more.
    More = '\u{E712}', "More";
    /// Settings.
    Settings = '\u{E713}', "Settings";
    /// Cut.
    Cut = '\u{E8C6}', "Cut";
    /// Copy.
    Copy = '\u{E8C8}', "Copy";
    /// Paste.
    Paste = '\u{E77F}', "Paste";
    /// Rename.
    Rename = '\u{E8AC}', "Rename";
    /// Share.
    Share = '\u{E72D}', "Share";
    /// Delete.
    Delete = '\u{E74D}', "Delete";
    /// Sort.
    Sort = '\u{E8CB}', "Sort";
    /// View.
    View = '\u{E8FD}', "BulletedList";
    /// Large icons.
    Grid = '\u{E8A9}', "ViewAll";
    /// Home tab, Home.
    Home = '\u{E80F}', "Home";
    /// Folder tab when the shell icon is unavailable.
    Folder = '\u{E8B7}', "Folder";
    /// Open file location.
    FolderOpen = '\u{E838}', "FolderOpen";
    /// New folder.
    NewFolder = '\u{E8F4}', "NewFolder";
    /// S3 tab, S3 location.
    Cloud = '\u{E753}', "Cloud";
    /// Terminal tab, Open in terminal.
    Terminal = '\u{E756}', "CommandPrompt";
    /// Storage tab, Scan storage.
    Storage = '\u{EB05}', "PieSingle";
    /// This PC.
    Pc = '\u{EC4E}', "ThisPC";
    /// Network.
    Network = '\u{E968}', "Network";
    /// Map network drive.
    MapDrive = '\u{E8CE}', "MapDrive";
    /// Pin.
    Pin = '\u{E718}', "Pin";
    /// Unpin.
    Unpin = '\u{E77A}', "Unpin";
    /// Properties, information.
    Info = '\u{E946}', "Info";
    /// Warning.
    Warning = '\u{E7BA}', "Warning";
    /// Error, Retry prompt.
    Error = '\u{E783}', "Error";
    /// Finished operation.
    Done = '\u{E930}', "Completed";
    /// Checked menu item, check box.
    Check = '\u{E73E}', "CheckMark";
    /// Open, Open in new window.
    OpenNew = '\u{E8A7}', "OpenInNewWindow";
    /// Open with.
    OpenWith = '\u{E7AC}', "OpenWith";
    /// Undo.
    Undo = '\u{E7A7}', "Undo";
    /// Pause.
    Pause = '\u{E769}', "Pause";
    /// Resume, play media.
    Play = '\u{E768}', "Play";
    /// Stop scan.
    Stop = '\u{E71A}', "Stop";
    /// Quick Look full screen.
    FullScreen = '\u{E740}', "FullScreen";
    /// Quick Look exit full screen.
    ExitFullScreen = '\u{E73F}', "BackToWindow";
    /// Zoom in.
    ZoomIn = '\u{E8A3}', "ZoomIn";
    /// Zoom out.
    ZoomOut = '\u{E71F}', "ZoomOut";
    /// Fit page.
    FitPage = '\u{E9A6}', "FitPage";
    /// Filter, column filter.
    Filter = '\u{E71C}', "Filter";
    /// No access.
    Lock = '\u{E72E}', "Lock";
    /// Copy as path, Copy S3 URI.
    Link = '\u{E71B}', "Link";
    /// Extract here, Extract to.
    Extract = '\u{F012}', "ZipFolder";
    /// Compress to.
    Compress = '\u{E7B8}', "Package";
    /// Preview pane toggle.
    PaneRight = '\u{E90D}', "DockRight";
    /// Vertical tabs, collapse tab strip.
    PaneLeft = '\u{E90C}', "DockLeft";
    /// Copy to.
    CopyTo = '\u{F413}', "CopyTo";
    /// Quick Look.
    QuickLook = '\u{E7B3}', "RedEye";
    /// Hidden items off.
    Hide = '\u{ED1A}', "Hide";
    /// Settings: Appearance.
    Appearance = '\u{E771}', "Personalize";
    /// Recent.
    Recent = '\u{E823}', "Recent";
    /// Reopen closed tab.
    History = '\u{E81C}', "History";
    /// Upload to S3.
    Upload = '\u{E898}', "Upload";
    /// Download from S3.
    Download = '\u{E896}', "Download";
    /// Settings: Terminal.
    Code = '\u{E943}', "Code";
    /// Clear terminal.
    Clear = '\u{EA99}', "Broom";
    /// Select all.
    SelectAll = '\u{E8B3}', "SelectAll";
    /// Group by.
    Group = '\u{E7C4}', "TaskView";
    /// Open in new window.
    NewWindow = '\u{E78B}', "NewWindow";
    /// Disconnect a network drive.
    Disconnect = '\u{E8CD}', "DisconnectDrive";
    /// Eject a removable drive.
    Eject = '\u{F847}', "Eject";
    /// Continue as administrator.
    Shield = '\u{EA18}', "Shield";
    /// Tiles view.
    Tiles = '\u{ECA5}', "Tiles";
    /// Current choice in a menu.
    Radio = '\u{E915}', "RadioBullet";
    /// Media preview: sound on.
    Volume = '\u{E767}', "Volume";
    /// Media preview: sound off.
    Mute = '\u{E74F}', "Mute";
    /// Media preview: previous.
    Previous = '\u{E892}', "Previous";
    /// Opens the navigation pane where the window is too narrow to show it.
    Navigation = '\u{E700}', "GlobalNavButton";
    /// Media preview: next.
    Next = '\u{E893}', "Next";
    /// Media preview: a sound without a cover.
    Music = '\u{EC4F}', "MusicNote";
    /// Edit what a file says about itself.
    Edit = '\u{E70F}', "Edit";
}

impl IconName {
    /// The character in Segoe MDL2 Assets, the icon font of Windows 10. It lacks two of ours, and a missing one is an
    /// empty box there.
    const fn old_glyph(self) -> char {
        match self {
            // MoveToFolder. Not Package, which is what stands beside it for Compress.
            Self::Extract => '\u{E8DE}',
            // View, an open eye that isn't quite the one of Quick Look. There is none that is crossed out.
            Self::Hide => '\u{E890}',
            _ => self.glyph(),
        }
    }

    /// The glyph as text for the icon font that this PC has, for the few places that shape text themselves.
    pub fn text(self, fonts: &Fonts) -> SharedString {
        let glyph = match fonts.has_old_icons() {
            true => self.old_glyph(),
            false => self.glyph(),
        };
        SharedString::from(glyph.encode_utf8(&mut [0; 4]).to_owned())
    }

    /// The size the design gives this glyph unless a control says otherwise: 12 for chevrons, 10 for the
    /// window's own glyphs and everything that closes something, 16 for the rest.
    pub const fn default_size(self) -> Pixels {
        match self {
            IconName::ChevronLeft
            | IconName::ChevronRight
            | IconName::ChevronDown
            | IconName::ChevronUp => metrics::CHEVRON_SIZE,
            IconName::Close | IconName::Minimize | IconName::Maximize | IconName::Restore => {
                metrics::DISMISS_GLYPH_SIZE
            }
            _ => metrics::ICON_SIZE,
        }
    }
}

/// What an [`Icon`] shows.
#[derive(Clone)]
pub enum IconSource {
    /// A glyph in the text colour of the control around it.
    Glyph(IconName),
    /// A picture that is already decoded, such as a shell icon. Ask for it at the size it is drawn at, in
    /// device pixels; Bex never scales a bitmap icon.
    Image(Arc<RenderImage>),
}

impl From<IconName> for IconSource {
    fn from(name: IconName) -> Self {
        Self::Glyph(name)
    }
}

impl From<Arc<RenderImage>> for IconSource {
    fn from(image: Arc<RenderImage>) -> Self {
        Self::Image(image)
    }
}

impl PartialEq for IconSource {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Glyph(a), Self::Glyph(b)) => a == b,
            (Self::Image(a), Self::Image(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// An icon in a square box of its own size, so that rows and buttons align whatever the glyph.
///
/// It is decoration: it has no id and no role. The control around it carries the name.
#[derive(IntoElement)]
pub struct Icon {
    source: IconSource,
    size: Option<Pixels>,
    color: Option<Hsla>,
}

impl Icon {
    /// An icon at its default size in the colour of the text around it.
    pub fn new(source: impl Into<IconSource>) -> Self {
        Self {
            source: source.into(),
            size: None,
            color: None,
        }
    }

    /// Overrides the size. Segoe Fluent Icons is drawn for 16; other sizes are for the cases the design names.
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = Some(size);
        self
    }

    /// Overrides the colour. Glyphs only; a picture keeps its own colours.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let size = self.size.unwrap_or(match &self.source {
            IconSource::Glyph(name) => name.default_size(),
            IconSource::Image(_) => metrics::ICON_SIZE,
        });
        let base = div().flex_none().size(size);
        match self.source {
            IconSource::Glyph(name) => {
                let mut base = base
                    .font(cx.theme().fonts.icons.clone())
                    .text_size(size)
                    .line_height(size)
                    // The glyph's advance is its em square. Never let a rounding error wrap it.
                    .whitespace_nowrap();
                if let Some(color) = self.color {
                    base = base.text_color(color);
                }
                base.child(name.text(&cx.theme().fonts))
            }
            IconSource::Image(image) => base.child(
                img(ImageSource::Render(image))
                    .size(size.max(px(1.)))
                    .object_fit(ObjectFit::Contain),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_glyph_is_in_the_private_use_area_and_unique() {
        let mut seen = HashSet::new();
        for icon in IconName::ALL {
            assert!(
                ('\u{E000}'..='\u{F8FF}').contains(&icon.glyph()),
                "{icon:?}"
            );
            assert!(seen.insert(icon.glyph()), "{icon:?} repeats a glyph");
        }
        // The 81 of the design, `ChevronLeft` for the scrolling tab strip, `Navigation` for narrow windows, and `Music`
        // and `Edit` for the player.
        assert_eq!(IconName::ALL.len(), 85);
    }

    #[test]
    fn windows_10_has_every_glyph() {
        let list: HashSet<u32> = include_str!("icons/segoe-mdl2-assets.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace)
            .map(|code| u32::from_str_radix(code, 16).unwrap())
            .collect();
        assert_eq!(list.len(), 1386);
        let mut seen = HashSet::new();
        for icon in IconName::ALL {
            let glyph = icon.old_glyph();
            assert!(
                list.contains(&u32::from(glyph)),
                "{icon:?} is an empty box on Windows 10: give it another glyph in `old_glyph`"
            );
            assert!(seen.insert(glyph), "{icon:?} repeats a glyph");
            // Another glyph only where there has to be one.
            let same = glyph == icon.glyph();
            assert_eq!(same, list.contains(&u32::from(icon.glyph())), "{icon:?}");
        }
    }
}
