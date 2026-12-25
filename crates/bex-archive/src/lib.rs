//! Archives: fast extraction, creation, and browsing an archive as a folder.
//!
//! Everything starts at [`Archives`]. The app makes one and registers it, and from then on an archive can be opened like
//! any folder: [`Location::Archive`](bex_core::Location) works in [`Backends`](bex_core::Backends).
//!
//! | | |
//! | --- | --- |
//! | Reads | zip (with ZIP64, all methods of 7-Zip and WinZip, ZipCrypto and AES), 7z, tar, and tar or single files packed with gzip, bzip2, xz and zstd |
//! | Writes | zip |
//! | Can't | rar, cab, iso, parts of an archive that was split |
//!
//! ```no_run
//! # use bex_archive::*;
//! # use bex_core::{Location, LocalPath, backend::Backends, job::JobCtl};
//! # fn run(services: &bex_platform::Services, zip: Location, dest: LocalPath) -> bex_core::error::Result<()> {
//! let backends = Backends::new();
//! bex_platform::register_disks(&backends);
//! let archives = Archives::new(services.places.clone());
//! archives.register(&backends);
//!
//! // On a worker thread. Another thread reads `ctl.stats`, and can call `ctl.set_paused(true)` and `ctl.cancel()`.
//! let ctl = JobCtl::new();
//! let summary = archives.extract(&backends, &zip, &dest, &ExtractOptions::default(), &Answers::default(), &ctl)?;
//! println!("{} of {} files could be extracted", summary.files, summary.wanted);
//! # Ok(())
//! # }
//! ```
//!
//! # Threads
//!
//! All of it blocks, except [`Archives::info`]: never call it on the main thread. Everything can be called from several
//! threads at once.
//!
//! # How it is put together
//!
//! `format` tells what a file is, by its content. `zip`, `sevenz` and `tar` read the list of files into a `tree`, which
//! `opened` keeps with the file. `browse` shows that tree as a backend. `extract` runs the pipeline of
//! docs/research/engines.md section 4: threads that unpack write through `out` into a hidden folder of `place`, which
//! gets its real name at the end. `known` keeps what was learned about the archives that somebody looks at.
//! `names` decides what a file may be called, and what letters its bytes are.
//!
//! An archive is a file from a stranger. No name, size, offset or link in it is believed: sizes are checked while
//! unpacking, memory is reserved only for what is there, and nothing is ever written through a link.

#![forbid(unsafe_code)]

mod archives;
mod browse;
mod contents;
mod create;
mod error;
mod extract;
mod format;
mod known;
mod names;
mod opened;
mod options;
mod out;
mod pipe;
mod place;
mod problem;
mod sevenz;
mod source;
mod tar;
#[cfg(test)]
mod tests;
mod tree;
mod xz;
mod zip;
mod zone;

pub use archives::{ArchiveInfo, Archives};
pub use create::{CreateOptions, Created, zip_name};
pub use error::is_damaged;
pub use format::{Codec, Format, folder_name};
pub use names::Encoding;
pub use options::{Answers, Ask, Conflict, ExtractOptions, Layout, Resolution, Summary};
pub use problem::{Problem, Why};
pub use zone::ZonePolicy;
