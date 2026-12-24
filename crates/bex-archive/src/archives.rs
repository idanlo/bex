//! The entry point of the crate.

use std::sync::Arc;

use bex_core::{
    backend::{Backend, Backends},
    error::{Error, Result},
    job::JobCtl,
    location::{Location, Scheme},
    path::LocalPath,
};
use bex_platform::{Places, Secret};
use parking_lot::Mutex;

use crate::{
    browse::Browsed,
    create::{self, CreateOptions, Created},
    extract::{Extraction, extract},
    format::Format,
    names::Encoding,
    options::{Ask, ExtractOptions, Summary},
    problem::Problem,
};

/// Everything Bex does with archives. Made once; clones share what they know.
#[derive(Clone)]
pub struct Archives {
    places: Arc<dyn Places>,
    /// The archives that were looked at last, the newest at the end.
    browsed: Arc<Mutex<Vec<Arc<Browsed>>>>,
}

/// How many archives keep their list of files. A list of 100,000 files takes about 15 MB.
const KEPT: usize = 4;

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
            places,
            browsed: Arc::default(),
        }
    }

    /// Makes [`Location::Archive`] work: listing and reading, through the backend of whatever holds the archive file.
    pub fn register(&self, backends: &Backends) {
        let browsed = self.browsed.clone();
        backends.register(Scheme::Archive, move |at, backends| {
            let Location::Archive { file, .. } = at else {
                return Err(Error::unsupported());
            };
            Ok(browse(&browsed, file, backends)? as Arc<dyn Backend>)
        });
    }

    fn find(&self, file: &Location) -> Option<Arc<Browsed>> {
        let browsed = self.browsed.lock();
        browsed.iter().find(|b| b.file().is_same(file)).cloned()
    }

    /// What the last listing found out. `None` if there was none, or while one is running. Quick.
    pub fn info(&self, file: &Location) -> Option<ArchiveInfo> {
        let index = self.find(file)?.index()?;
        let contents = &index.contents;
        Some(ArchiveInfo {
            format: index.format,
            encrypted: contents.encrypted,
            encoding: contents.encoding,
            incomplete: contents.incomplete,
            files: contents.tree.items.len() as u64,
            folders: contents.tree.folders.len() as u64 - 1,
            bytes: contents.tree.bytes,
            problems: contents.problems.list.clone(),
        })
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
        browse(&self.browsed, file, backends)?.set_password(password);
        Ok(())
    }

    /// Reads the names in an archive in another way from the next listing on. `None` guesses again. Can wait for a
    /// listing that is running.
    pub fn set_encoding(
        &self,
        backends: &Backends,
        file: &Location,
        encoding: Option<Encoding>,
    ) -> Result<()> {
        browse(&self.browsed, file, backends)?.set_encoding(encoding);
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
        if let Some(browsed) = self.find(file) {
            let chosen = browsed.chosen();
            options.password = options.password.or(chosen.password);
            if options.encoding.is_none() || options.encoding == chosen.encoding {
                options.encoding = chosen.encoding;
                known = browsed.known(ctl.cancel_flag());
            }
        }
        extract(Extraction {
            backend: backends.for_location(file)?,
            places: &*self.places,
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

/// The archive among the ones that are known, or a new one. Touches no disk.
fn browse(
    known: &Mutex<Vec<Arc<Browsed>>>,
    file: &Location,
    backends: &Backends,
) -> Result<Arc<Browsed>> {
    let take = |known: &mut Vec<Arc<Browsed>>| {
        let at = known.iter().position(|b| b.file().is_same(file))?;
        Some(known.remove(at))
    };
    let found = take(&mut known.lock());
    let archive = match found {
        Some(archive) => archive,
        // Not under the lock: for an archive in an archive this comes back here.
        None => Arc::new(Browsed::new(file.clone(), backends.for_location(file)?)),
    };
    let mut known = known.lock();
    // Somebody else may have been here in the meantime. Then theirs counts, it may know more.
    let archive = take(&mut known).unwrap_or(archive);
    if known.len() == KEPT {
        known.remove(0);
    }
    known.push(archive.clone());
    Ok(archive)
}
