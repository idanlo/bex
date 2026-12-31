//! Icons and thumbnails from the shell.

use std::sync::Arc;

use bex_core::{
    entry::{Attrs, Entry, Kind},
    job::Cancel,
    path::LocalPath,
};

use crate::Reply;

/// A picture: blue, green, red, alpha, top row first, four bytes per pixel.
///
/// The alpha is straight, which is what GPUI wants: `ImageFrame::from_bgra(width, height, pixels, ..)` takes the
/// pixels as they are. For GDI and drag images there is [`premultiplied`](Self::premultiplied).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Pixels per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// What an icon is wanted for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconOf {
    /// All files with an extension, in lower case and without a dot. Touches no file.
    Extension(Arc<str>),
    /// An ordinary folder.
    Folder,
    /// One file or folder that may have an icon of its own: programs, shortcuts, customized folders, drives. Opens the
    /// file, so ask only for what can be seen. A shortcut comes with its arrow.
    ///
    /// Types that never have an icon of their own get that of their type. So does what can't be looked at: files that are
    /// only in the cloud, shortcuts to such files, and whatever is on a server that doesn't answer. Finding out about the
    /// server takes five seconds the first time. Icons of other items don't wait for it.
    Item(LocalPath),
    /// A letter for a share, whichever it is. Asks no server, so that every drive can have its picture at once.
    NetworkDrive {
        /// Otherwise with the mark of one that is not connected.
        connected: bool,
    },
    /// The Recycle Bin. The empty one, whatever is in it: nobody follows that.
    RecycleBin,
    /// The arrow in the corner that marks a link, alone on a transparent picture. Draw it over the icon of symbolic
    /// links and junctions. Shortcuts have it already.
    LinkArrow,
    /// A program, as [`App::icon`](crate::App::icon) says where its icon is. One without an icon gets the one that Windows
    /// has for programs.
    Program {
        /// An `.exe` or another file with icons in it, or a packaged app as the shell names it.
        place: Arc<str>,
        /// Which icon of the file.
        number: i32,
    },
}

impl IconOf {
    /// The types whose files each have an icon of their own.
    pub const OWN_ICONS: [&str; 9] = [
        "exe",
        "lnk",
        "url",
        "ico",
        "cur",
        "ani",
        "scr",
        "msc",
        "appref-ms",
    ];

    /// What to ask for to show an entry of a listing. Quick: decides from the entry alone.
    ///
    /// `folder` is where the entry is, or `None` where that is not on a disk, as for S3 and archives. Links also need
    /// the [`LinkArrow`](Self::LinkArrow).
    pub fn entry(entry: &Entry, folder: Option<&LocalPath>) -> Self {
        // Looking at these would download them, wander off to where they lead, or find nothing.
        let elsewhere = Attrs::DEHYDRATED | Attrs::LINK | Attrs::JUNCTION | Attrs::APP_ALIAS;
        let own = |wanted: bool| {
            let folder = folder.filter(|_| wanted && !entry.attrs.intersects(elsewhere))?;
            folder.join(&entry.name).map(Self::Item)
        };
        if entry.kind != Kind::File {
            // How Windows marks folders with a `desktop.ini` that counts.
            let marked = entry.attrs.intersects(Attrs::READ_ONLY | Attrs::SYSTEM);
            return own(marked).unwrap_or(Self::Folder);
        }
        let extension = String::from_utf8_lossy(entry.name.as_ref().extension()).to_lowercase();
        own(Self::OWN_ICONS.contains(&extension.as_str()))
            .unwrap_or_else(|| Self::Extension(extension.into()))
    }
}

/// Icons as Explorer shows them (windows-shell.md, section 4). Looked up on a thread of its own, `bex-shell`.
///
/// Rows never wait for an icon: they show a generic one until the answer is there.
pub trait Icons: Send + Sync {
    /// Asks for an icon of exactly `size` physical pixels: 16 at 150% is 24.
    ///
    /// It is smaller if the icon was never drawn that large, which happens above 48. Show it at its own size then, in
    /// the middle, as Explorer does.
    ///
    /// The same `Arc` comes back for items that share an icon, so textures can be cached by its address, as long as the
    /// `Arc` is kept with the texture.
    ///
    /// The newest request goes first. When more than a thousand are waiting, the oldest are answered with `Cancelled`:
    /// ask again if the row can still be seen. Any other error is rare and means that there is none for now.
    fn icon(&self, of: IconOf, size: u32, reply: Reply<Arc<Image>>);

    /// Forgets everything, after file associations changed.
    fn clear(&self);
}

/// Which thumbnail is wanted, and how much work it may take.
#[derive(Clone, Debug)]
pub struct ThumbnailRequest {
    /// The file.
    pub path: LocalPath,
    /// Longest side in physical pixels. A picture that is smaller comes in its own size.
    pub size: u32,
    /// Answer from Windows' cache or fail with `NotFound`, in under a millisecond. Ask like this while scrolling, and
    /// without it only for rows that stay visible. Files that are not downloaded are always treated like this.
    ///
    /// The picture is smaller than asked if Explorer has only shown a smaller one so far. Good enough while scrolling;
    /// asking again without this gives the right size.
    pub cached_only: bool,
    /// Set it when the row scrolls away. A request that has not started is then dropped.
    pub cancel: Cancel,
}

/// Thumbnails from Explorer's cache, made by whatever codecs are installed. On threads of their own, `bex-thumbs`.
pub trait Thumbnails: Send + Sync {
    /// Asks for a thumbnail. Newer requests go first: they are what the person looks at. Thumbnails that have to be made
    /// wait until everything in the cache was delivered, so one request without `cached_only` is enough.
    ///
    /// Fails with `Unsupported` if Windows can't make one for this file: show its icon. A clean Windows makes none for PDF
    /// and Office files. A file that takes longer than five seconds gets the same answer, and isn't tried again until Bex
    /// is restarted. `Offline` means that its server doesn't answer; asking again after 15 seconds can help.
    fn thumbnail(&self, request: ThumbnailRequest, reply: Reply<Image>);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::name::Name;

    fn icon(name: &str, kind: Kind, attrs: Attrs) -> IconOf {
        let entry = Entry {
            name: Name::from(name),
            kind,
            attrs,
            ..Entry::default()
        };
        IconOf::entry(&entry, LocalPath::parse(r"C:\a").as_ref())
    }

    #[test]
    fn only_some_items_have_an_icon_of_their_own() {
        let none = Attrs::empty();
        let item = |name: &str| IconOf::Item(LocalPath::parse(&format!(r"C:\a\{name}")).unwrap());
        let extension = |text: &str| IconOf::Extension(text.into());
        assert_eq!(icon("a.PDF", Kind::File, none), extension("pdf"));
        assert_eq!(icon("Makefile", Kind::File, none), extension(""));
        assert_eq!(icon("Setup.EXE", Kind::File, none), item("Setup.EXE"));
        assert_eq!(
            icon("Setup.exe", Kind::File, Attrs::DEHYDRATED),
            extension("exe")
        );
        assert_eq!(icon("x.lnk", Kind::File, Attrs::LINK), extension("lnk"));
        assert_eq!(icon("b", Kind::Folder, none), IconOf::Folder);
        assert_eq!(icon("Music", Kind::Folder, Attrs::READ_ONLY), item("Music"));
        assert_eq!(
            icon("b", Kind::Folder, Attrs::SYSTEM | Attrs::JUNCTION),
            IconOf::Folder
        );
        let entry = Entry {
            name: Name::from("tool.exe"),
            ..Entry::default()
        };
        assert_eq!(IconOf::entry(&entry, None), extension("exe"));
    }
}
