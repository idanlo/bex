//! Contracts and pure logic shared by every Bex crate: locations, entries, the [`Backend`]
//! interface, jobs, sorting and the directory model. No OS calls, no GPUI.
//!
//! Ownership and boundaries: see `docs/architecture.md`, sections 3 and 4.
//!
//! | Module | Holds |
//! | --- | --- |
//! | [`name`], [`path`], [`location`] | File names, paths and places, with Windows' rules, as WTF-8 |
//! | [`entry`] | One item of a listing: kind, attributes, times, identity |
//! | [`error`], [`job`] | Errors the UI can act on. Cancelling, pausing, counting |
//! | [`backend`] | What disks, S3 and archives implement, and the registry that finds them |
//! | [`sort`] | Sort keys for names |
//! | [`dir`] | An open folder: listing, order, filter, changes, selection, snapshots for the UI |
//! | [`worker`] | Named threads that end when idle |
//! | [`testing`] | A backend in memory that can fail, stall or fill up |

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod backend;
pub mod dir;
pub mod entry;
pub mod error;
pub mod job;
pub mod location;
pub mod name;
pub mod path;
pub mod sort;
pub mod testing;
pub mod worker;
mod wtf8;

pub use backend::{Backend, Backends, Caps, ListPlace, Meta, Sink, VolumeKey, WriteOpts};
pub use entry::{Attrs, Entry, Extra, FileId, Kind, Time};
pub use error::{Error, ErrorKind, Reason, Result};
pub use job::{Cancel, JobCtl, Progress, Stats, Transit};
pub use location::{ConnId, Location, Scheme};
pub use name::{Name, NameRef};
pub use path::LocalPath;
