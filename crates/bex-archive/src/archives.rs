//! The entry point of the crate.

use std::sync::Arc;

use bex_core::{
    backend::{Backend, Backends},
    error::{Error, Result},
    job::{Cancel, JobCtl},
    location::{Location, Scheme},
    path::LocalPath,
};
use bex_platform::{Places, Secret};

use crate::{
    create::{self, CreateOptions, Created},
    extract::{Extraction, extract},
    format::Format,
    known::Known,
    names::Encoding,
    options::{Ask, ExtractOptions, Summary},
    problem::Problem,
};

/// Everything Bex does with archives. Made once; clones share what they know.
///
/// The last four archives that were browsed keep their list of files in memory, and a packed tar also an unpacked copy in
/// the folder for temporary files, at most 2 GB. After five minutes without use this goes, and is made again when
/// somebody comes back. [`forget`](Self::forget) lets go of it at once.
#[derive(Clone)]
pub struct Archives {
    pub(crate) known: Arc<Known>,
}

/// What is known about an archive that is being browsed.
#[derive(Clone, Debug)]
pub struct ArchiveInfo {
    /// What kind it is.
    pub format: Format,
    /// Some or all files need a password.
    pub encrypted: bool,
    /// How the names were read that don't say how they are written. `None` if there are none: then an "Encoding" menu
    /// would do nothing.
    pub encoding: Option<Encoding>,
    /// The list of files is damaged, and there may be more files than it shows.
    pub incomplete: bool,
    /// Files and folders in the whole archive.
    pub files: u64,
    #[allow(missing_docs)]
    pub folders: u64,
    /// Unpacked size of all files.
    pub bytes: u64,
    /// What is not in the list, and why.
    pub problems: Vec<Problem>,
}

impl Archives {
    /// `places` is asked how much space is left before an extraction.
    pub fn new(places: Arc<dyn Places>) -> Self {
        Self {
            known: Arc::new(Known::new(places)),
        }
    }

    /// Makes [`Location::Archive`] work: listing and reading, through the backend of whatever holds the archive file.
    pub fn register(&self, backends: &Backends) {
        let known = self.known.clone();
        backends.register(Scheme::Archive, move |at, backends| {
            let Location::Archive { file, .. } = at else {
                return Err(Error::unsupported());
            };
            Ok(known.browse(file, backends)? as Arc<dyn Backend>)
        });
    }

    /// What the last listing found out. `None` if there was none, or while one is running. Quick.
    pub fn info(&self, file: &Location) -> Option<ArchiveInfo> {
        self.known.find(file)?.info()
    }

    /// Call this when the last tab leaves an archive: it lets go of everything about it and about the archives inside
    /// it, the password included. Nothing breaks if somebody still looks at it, or comes back; it is read again.
    pub fn forget(&self, file: &Location) {
        self.known.forget(file);
    }

    /// The password for browsing an archive, and tried first when extracting from it. It is kept in memory while the
    /// archive is among the ones that were used last. Ask for it when listing or reading fails with
    /// [`ErrorKind::Auth`](bex_core::ErrorKind::Auth), then try again: that is also how to find out whether it was right.
    pub fn set_password(
        &self,
        backends: &Backends,
        file: &Location,
        password: Option<Secret>,
    ) -> Result<()> {
        self.known.browse(file, backends)?.set_password(password);
        Ok(())
    }

    /// Whether the archive has files that need a password, and none was given yet. It is known once the archive was
    /// listed; one whose names are protected too can't be listed, and fails with
    /// [`ErrorKind::Auth`](bex_core::ErrorKind::Auth) instead. Quick.
    pub fn is_locked(&self, file: &Location) -> bool {
        self.known.find(file).is_some_and(|known| known.is_locked())
    }

    /// Tries a password, and keeps it like [`set_password`](Self::set_password) if it opens the archive. `Err` with kind
    /// `Auth` if it doesn't. Unpacks a file for that, so it **blocks**.
    pub fn unlock(
        &self,
        backends: &Backends,
        file: &Location,
        password: Secret,
        cancel: &Cancel,
    ) -> Result<()> {
        self.known.browse(file, backends)?.unlock(password, cancel)
    }

    /// Reads the names in an archive in another way from the next listing on. `None` guesses again. Can wait for a
    /// listing that is running.
    pub fn set_encoding(
        &self,
        backends: &Backends,
        file: &Location,
        encoding: Option<Encoding>,
    ) -> Result<()> {
        self.known.browse(file, backends)?.set_encoding(encoding);
        Ok(())
    }

    /// Extracts an archive into a folder on a disk, or a part of it. Blocks until it is done.
    ///
    /// - Nothing appears in `dest` before the end. An error or a cancelled job leaves it exactly as it was.
    /// - One damaged file doesn't stop the others. What is missing is in [`Summary::problems`]. `Err` means that there is
    ///   nothing at all.
    /// - The questions in `ask` are asked on this thread.
    /// - Progress is in `ctl.stats`. For a packed tar it counts the bytes read from the archive, because nobody knows how
    ///   many will come out. The number of files then grows until the end.
    ///
    /// `dest` is created if it doesn't exist.
    pub fn extract(
        &self,
        backends: &Backends,
        file: &Location,
        dest: &LocalPath,
        options: &ExtractOptions,
        ask: &dyn Ask,
        ctl: &JobCtl,
    ) -> Result<Summary> {
        let mut options = options.clone();
        let mut known = None;
        if let Some(browsed) = self.known.find(file) {
            let chosen = browsed.chosen();
            options.password = options.password.or(chosen.password);
            if options.encoding.is_none() || options.encoding == chosen.encoding {
                options.encoding = chosen.encoding;
                known = browsed.known(ctl.cancel_flag());
            }
        }
        extract(Extraction {
            backend: backends.for_location(file)?,
            places: self.known.places(),
            file,
            known,
            dest,
            options: &options,
            ask,
            ctl,
        })
    }

    /// Packs files and folders into a new zip. Blocks until it is done.
    ///
    /// The zip appears under its name when it is complete. If that name is taken, it gets a number:
    /// [`Created::file`] says where it is. Files that can't be read are left out and listed.
    pub fn create_zip(
        &self,
        backends: &Backends,
        items: &[Location],
        target: &LocalPath,
        options: &CreateOptions,
        ctl: &JobCtl,
    ) -> Result<Created> {
        create::zip(backends, items, target, options, ctl)
    }
}
