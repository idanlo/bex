//! Windows services behind small traits, with a plain fallback so that everything builds and tests on macOS.
//!
//! Ownership and boundaries: see `docs/architecture.md`, sections 3 and 5.
//!
//! # Using it
//!
//! `bex-app` builds one [`Services`] value and hands its parts to the engines through their constructors and to the UI
//! through the `init` of each crate. [`register_disks`] makes disks and shares available as a `Backend`. Call
//! [`process::init`] first.
//!
//! # Which calls may block
//!
//! The main thread never waits for a disk, the network, the shell or COM, so every trait says which of its methods
//! are safe there. There are three kinds:
//!
//! - **Quick**: returns in microseconds and touches no file. Fine on the main thread.
//! - **Asks**: takes a [`Reply`] and returns at once. The answer comes on a thread of the service. Send it through a
//!   channel that a `cx.spawn` task waits on. A reply that is dropped without being called means the service went away.
//! - **Blocks**: call it on a worker thread.
//!
//! # Not on Windows
//!
//! [`Services::fallback`] works anywhere, for tests and for a look at the UI on a Mac. Dragging files, the recycle bin
//! and the watcher have no plain version: there every call answers `ErrorKind::Unsupported`.

#![warn(missing_docs)]

use std::sync::Arc;

use bex_core::{backend::Backends, error::Result, location::Scheme, sort::SortKeyer};

mod clipboard;
mod drag_drop;
mod fallback;
mod fast_ops;
mod format;
pub mod give_way;
#[cfg(any(windows, test))]
mod hangs;
#[cfg(any(windows, test))]
mod hdrop;
mod images;
pub mod instance;
pub mod legacy;
mod listing;
#[cfg(any(windows, test))]
mod manifest;
#[cfg(any(windows, test))]
mod notices;
#[cfg(any(windows, test))]
mod pasted;
#[cfg_attr(not(windows), allow(dead_code))] // only Windows has such programs
mod pins;
mod pixels;
mod places;
#[cfg(any(windows, test))]
mod pool;
pub mod process;
mod programs;
mod recycle_bin;
#[cfg(any(windows, test))]
mod refusal;
mod rewrite;
mod secrets;
#[cfg(any(windows, test))]
mod settled;
mod shell;
pub mod show_in_folder;
mod system;
pub mod unfinished;
mod unsupported;
mod watcher;
#[cfg(windows)]
mod win;
pub mod win_e;
mod window;
mod zone;

pub use clipboard::{Clipboard, FileIntent, FilesOnClipboard, Pasted, paths_as_text};
pub use drag_drop::{
    Drag, DragDone, DragDrop, DragImage, DragItem, DragState, DropAnswer, DropEffects, DropEvent,
    DropHandler, DropTag, default_drop_effect,
};
pub use fallback::{MemoryClipboard, MemorySecrets, StdDisk, StdFileOps};
pub use fast_ops::{AdminTask, FastOps, PARTIAL_SUFFIX, Program, partial_name};
pub use format::Format;
pub use images::{IconOf, Icons, Image, ThumbnailRequest, Thumbnails};
pub use pins::{OutsidePin, OutsidePins, OutsideRecents, PinGroup, PinSource, PinsVersion};
pub use places::{Drive, DriveKind, KnownFolder, Places, VolumeInfo, VolumeProbe};
pub use programs::{find_program, start_program};
pub use recycle_bin::{Recyclable, RecycleBin, Recycled};
pub use rewrite::rewrite;
pub use secrets::{Secret, Secrets};
pub use shell::{
    App, ChosenFolder, FolderQuestion, MenuChoice, MenuItem, MenuTarget, NewContent, NewItem,
    OpenAs, Shell,
};
pub use system::{Accent, BackdropFacts, ContrastColors, Look, Rgb, System, which_windows};
pub use unsupported::Unsupported;
pub use watcher::{WatchEvent, Watcher};
pub use window::{hear_first_front, is_on_another_desktop, keeps_mica, place_behind};
pub use zone::ZoneMark;

#[cfg(windows)]
pub use crate::win::{disk::LocalBackend, drag_window::DragWindow, sort::compare_like_explorer};

/// The backend for disks and shares: the one for Windows, or the standard library's elsewhere.
#[cfg(not(windows))]
pub type LocalBackend = StdDisk;

/// `StrCmpLogicalW`, to check our sort keys against. `None` where it doesn't exist.
#[cfg(not(windows))]
pub fn compare_like_explorer(
    _: bex_core::NameRef<'_>,
    _: bex_core::NameRef<'_>,
) -> Option<std::cmp::Ordering> {
    None
}

/// Takes the answer of a service. Called once, on a thread of the service: do nothing slow in it.
///
/// On Windows that is never the thread that asked, so whoever asks may hold a lock that the answer needs. The fallback,
/// for tests and the Mac, answers before the call returns.
pub type Reply<T> = Box<dyn FnOnce(Result<T>) + Send>;

/// Called when something changed, on any thread, possibly several times for one change. Only wake somebody in it.
pub type Changed = Arc<dyn Fn() + Send + Sync>;

/// Keeps a callback registered. Dropping it ends that.
#[must_use = "the callback is removed when this is dropped"]
pub struct Registration(Option<Box<dyn FnOnce() + Send>>);

impl Registration {
    /// `end` runs when the registration is dropped.
    pub fn new(end: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(end)))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(end) = self.0.take() {
            end();
        }
    }
}

/// The window that dialogs and menus belong to: an `HWND` as a number, as `raw-window-handle` gives it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Owner(pub isize);

impl Owner {
    /// No window. Dialogs then stand on their own, and may open behind Bex.
    pub const NONE: Owner = Owner(0);
}

/// One of each service. Cheap to clone.
#[derive(Clone)]
#[allow(missing_docs)] // each field is named after its trait, which has the documentation
pub struct Services {
    pub sort_keyer: Arc<dyn SortKeyer>,
    pub places: Arc<dyn Places>,
    pub icons: Arc<dyn Icons>,
    pub thumbnails: Arc<dyn Thumbnails>,
    pub shell: Arc<dyn Shell>,
    pub clipboard: Arc<dyn Clipboard>,
    pub drag_drop: Arc<dyn DragDrop>,
    pub recycle_bin: Arc<dyn RecycleBin>,
    pub fast_ops: Arc<dyn FastOps>,
    pub watcher: Arc<dyn Watcher>,
    pub format: Arc<dyn Format>,
    pub system: Arc<dyn System>,
    pub secrets: Arc<dyn Secrets>,
}

impl Services {
    /// The services of the system Bex runs on. Quick: nothing is asked and no thread starts before a service is used.
    #[cfg(windows)]
    pub fn new() -> Self {
        use crate::win;
        Self {
            sort_keyer: Arc::new(win::sort::WindowsKeyer),
            places: Arc::new(win::places::WindowsPlaces),
            icons: Arc::new(win::shell::WindowsIcons),
            thumbnails: Arc::new(win::shell::WindowsThumbnails::new()),
            shell: Arc::new(win::shell::WindowsShell::new()),
            clipboard: Arc::new(win::clipboard::WindowsClipboard::default()),
            drag_drop: Arc::new(win::drag_drop::WindowsDragDrop),
            recycle_bin: Arc::new(win::file_operation::WindowsRecycleBin),
            fast_ops: Arc::new(win::file_ops::WindowsFileOps),
            watcher: Arc::new(win::watcher::WindowsWatcher::default()),
            format: Arc::new(win::format::WindowsFormat),
            system: Arc::new(win::system::WindowsSystem),
            secrets: Arc::new(win::secrets::WindowsSecrets),
        }
    }

    /// The services of the system Bex runs on: the fallback, since this is not Windows.
    #[cfg(not(windows))]
    pub fn new() -> Self {
        Self::fallback()
    }

    /// Services that work anywhere, with generic answers: for tests, and for working on the UI on a Mac.
    pub fn fallback() -> Self {
        Self {
            sort_keyer: Arc::new(bex_core::sort::NaturalKeyer),
            places: Arc::new(fallback::StdPlaces),
            icons: Arc::new(fallback::GenericIcons::default()),
            thumbnails: Arc::new(fallback::NoThumbnails),
            shell: Arc::new(fallback::GenericShell),
            clipboard: Arc::new(MemoryClipboard::default()),
            drag_drop: Arc::new(Unsupported),
            recycle_bin: Arc::new(Unsupported),
            fast_ops: Arc::new(StdFileOps),
            watcher: Arc::new(Unsupported),
            format: Arc::new(fallback::GenericFormat),
            system: Arc::new(fallback::GenericSystem),
            secrets: Arc::new(MemorySecrets::default()),
        }
    }
}

impl Default for Services {
    fn default() -> Self {
        Self::new()
    }
}

/// Registers disks and shares for `Scheme::Local`.
///
/// There is one [`LocalBackend`] per drive or share, because what can be done differs: a network share has no recycle
/// bin, a DVD can't be written to.
pub fn register_disks(backends: &Backends) {
    let disks = places::ByRoot::default();
    backends.register(Scheme::Local, move |at, _| {
        Ok(disks.get(at.local().ok_or_else(bex_core::Error::unsupported)?))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::location::Location;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[test]
    fn registrations_end_when_dropped() {
        static ENDED: AtomicUsize = AtomicUsize::new(0);
        let registration = Registration::new(|| _ = ENDED.fetch_add(1, Relaxed));
        assert_eq!(ENDED.load(Relaxed), 0);
        drop(registration);
        assert_eq!(ENDED.load(Relaxed), 1);
    }

    #[test]
    fn services_can_be_shared_between_threads() {
        fn shared<T: Send + Sync + Clone>(_: &T) {}
        shared(&Services::new());
        shared(&Services::fallback());
    }

    #[test]
    fn one_backend_per_drive() {
        let backends = Backends::new();
        register_disks(&backends);
        let get = |text: &str| {
            backends
                .for_location(&Location::parse(text).unwrap())
                .unwrap()
        };
        assert!(Arc::ptr_eq(&get(r"C:\a"), &get(r"c:\b\c")));
        assert!(!Arc::ptr_eq(&get(r"C:\a"), &get(r"D:\a")));
        assert!(!Arc::ptr_eq(&get(r"\\server\a\x"), &get(r"\\server\b\x")));
    }
}
