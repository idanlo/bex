//! Settings, window and tab state, per-folder view state, pins, S3 connections, and the data folder they live in. Also
//! the log file and start-up timings.
//!
//! Ownership and boundaries: see `docs/architecture.md`, sections 3 and 8.
//!
//! ```no_run
//! use bex_settings::{DataFolder, Settings, logger, perf};
//!
//! let folder = DataFolder::open();
//! logger::init(&folder);
//! perf::init(None); // or `bex_platform::process::age()`
//! let settings = folder.store::<Settings>(); // reads the file: a few hundred bytes
//! if settings.get().show_hidden { /* ... */ }
//! settings.update(|s| s.show_hidden = true); // takes effect now, and is on disk half a second later
//! // At the end of the process:
//! settings.flush();
//! logger::flush();
//! ```
//!
//! Every file survives damage. A value that makes no sense is replaced by its default, and the file is copied aside as
//! `*.corrupt.json` first. A file that isn't JSON at all is moved there.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod connections;
mod folders;
pub mod logger;
pub mod perf;
mod place;
mod settings;
mod state;
mod store;

pub use connections::{
    AcceptedCertificate, Addressing, ByItself, Connection, Connections, FetchedCertificate, Proxy,
    SignIn, Trust, VouchedCertificate,
};
pub use folders::{Column, FolderView, FolderViews, ViewMode};
pub use place::Place;
pub use settings::{
    Animation, NewTab, PreviewLimit, RowHeight, Settings, TabPosition, Theme, UnknownCertificate,
    WinEOffer, WindowBackground,
};
pub use state::{RecentFile, RecentFolder, State, TabState, WindowState};
pub use store::{DataFolder, Document, Store, Unread};
