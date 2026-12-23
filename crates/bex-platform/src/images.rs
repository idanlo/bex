//! Icons and thumbnails from the shell.

use std::sync::Arc;

use bex_core::{job::Cancel, path::LocalPath};

use crate::Reply;

/// A picture: premultiplied BGRA, top row first, four bytes per pixel.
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
    /// file, so not for shares that are gone or files that are only in the cloud.
    Item(LocalPath),
}

/// Icons as Explorer shows them (windows-shell.md, section 4). Looked up on a thread of its own, `bex-shell`.
///
/// Rows never wait for an icon: they show a generic one until the answer is there.
pub trait Icons: Send + Sync {
    /// Asks for an icon that is at least `size` physical pixels wide, if there is one.
    ///
    /// The same `Arc` comes back for items that share an icon, so textures can be cached by its address.
    fn icon(&self, of: IconOf, size: u32, reply: Reply<Arc<Image>>);

    /// Forgets everything, after file associations changed.
    fn clear(&self);
}

/// Which thumbnail is wanted, and how much work it may take.
#[derive(Clone, Debug)]
pub struct ThumbnailRequest {
    /// The file.
    pub path: LocalPath,
    /// Longest side in physical pixels.
    pub size: u32,
    /// Answer from Windows' cache or fail with `NotFound`, in under a millisecond. Ask like this while scrolling, and
    /// without it only for rows that stay visible. The only way allowed for files that are not downloaded.
    pub cached_only: bool,
    /// Set it when the row scrolls away. A request that has not started is then dropped.
    pub cancel: Cancel,
}

/// Thumbnails from Explorer's cache, made by whatever codecs are installed. On threads of their own, `bex-thumbs`.
pub trait Thumbnails: Send + Sync {
    /// Asks for a thumbnail. Newer requests go first: they are what the person looks at.
    fn thumbnail(&self, request: ThumbnailRequest, reply: Reply<Image>);
}
