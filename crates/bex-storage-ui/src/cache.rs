//! The last scan of each place, on disk, so that a later visit shows its map at once: ux-spec.md, section 17.
//!
//! One file for each place, about 45 bytes for each file and folder in it. A damaged or outdated file is as good as none,
//! and the place is read again behind the map in any case.

use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write as _},
    path::{Path, PathBuf},
    time::SystemTime,
};

use bex_core::Location;
use bex_scan::Saved;

/// Places that are remembered.
const MOST_FILES: usize = 8;
/// Bytes for all of them together. The last one stays also when it is larger: a server with ten million files.
const MOST_BYTES: u64 = 200_000_000;
/// A scan that took less than this isn't worth a file: reading the place again is as quick.
const LEAST_ITEMS: usize = 20_000;
const EXTENSION: &str = "scan";

/// The folder with the files. Every method blocks.
#[derive(Clone, Debug)]
pub struct Cache {
    folder: PathBuf,
    least: usize,
}

impl Cache {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            least: LEAST_ITEMS,
        }
    }

    /// Keeps the small disks of tests too.
    #[cfg(test)]
    pub fn of_everything(folder: PathBuf) -> Self {
        Self { folder, least: 0 }
    }

    fn file(&self, root: &Location) -> PathBuf {
        let name = fingerprint(&root.folder_key());
        self.folder.join(format!("{name:016x}.{EXTENSION}"))
    }

    /// The last scan of a place, if there is one.
    pub fn read(&self, root: &Location) -> Option<Saved> {
        let file = File::open(self.file(root)).ok()?;
        match Saved::read(BufReader::new(file)) {
            Ok(saved) if saved.tree.root().is_same(root) => Some(saved),
            Ok(_) => None,
            Err(error) => {
                log::info!("the last scan can't be used: {error}");
                None
            }
        }
    }

    /// Keeps a scan for the next visit.
    pub fn write(&self, saved: &Saved) {
        if saved.tree.len() < self.least {
            return;
        }
        if let Err(error) = self.try_write(saved) {
            log::warn!("the scan can't be kept for the next visit: {error}");
        }
        self.tidy();
    }

    fn try_write(&self, saved: &Saved) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let target = self.file(saved.tree.root());
        // Another window can write the same one, and a crash must not leave half a file.
        let draft = target.with_extension(format!("{}.tmp", std::process::id()));
        let written = (|| {
            let mut file = BufWriter::with_capacity(1 << 18, File::create(&draft)?);
            saved
                .write(&mut file)
                .map_err(|error| io::Error::other(error.to_string()))?;
            file.flush()
        })();
        written
            .and_then(|()| fs::rename(&draft, &target))
            .inspect_err(|_| _ = fs::remove_file(&draft))
    }

    /// Forgets the places nobody looked at for longest.
    fn tidy(&self) {
        let Ok(files) = fs::read_dir(&self.folder) else {
            return;
        };
        let mut files: Vec<(SystemTime, PathBuf, u64)> = files
            .flatten()
            .filter(|file| has_extension(&file.path()))
            .filter_map(|file| {
                let about = file.metadata().ok()?;
                Some((about.modified().ok()?, file.path(), about.len()))
            })
            .collect();
        files.sort_unstable_by(|a, b| b.cmp(a));
        let mut bytes = 0;
        for (i, (_, file, size)) in files.iter().enumerate() {
            bytes += size;
            if i >= MOST_FILES || (i > 0 && bytes > MOST_BYTES) {
                _ = fs::remove_file(file);
            }
        }
    }
}

fn has_extension(file: &Path) -> bool {
    file.extension().is_some_and(|it| it == EXTENSION)
}

/// FNV-1a. The hashes of the standard library may change from one version to the next.
fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files_never_change() {
        assert_eq!(fingerprint(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fingerprint("a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn what_is_not_a_scan_is_ignored() {
        let folder = std::env::temp_dir().join(format!("bex-storage-ui-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        let cache = Cache::new(folder.clone());
        let root = Location::parse(r"C:\").expect("a place");
        assert!(cache.read(&root).is_none());
        fs::write(cache.file(&root), b"not a scan at all").expect("a file");
        assert!(cache.read(&root).is_none());
        for i in 0..MOST_FILES + 3 {
            fs::write(folder.join(format!("{i}.{EXTENSION}")), b"").expect("a file");
        }
        cache.tidy();
        assert_eq!(fs::read_dir(&folder).expect("a folder").count(), MOST_FILES);
        fs::remove_dir_all(&folder).expect("it was mine");
    }

    #[test]
    fn large_scans_push_out_old_ones() {
        let folder = std::env::temp_dir().join(format!("bex-storage-size-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        let cache = Cache::new(folder.clone());
        // Holes and no data, so no disk is filled.
        let put = |name: &str, age: u64, size: u64| {
            let file = File::create(folder.join(format!("{name}.{EXTENSION}"))).expect("a file");
            file.set_len(size).expect("a size");
            let then = SystemTime::now() - std::time::Duration::from_secs(age);
            file.set_modified(then).expect("a time");
        };
        let left = || {
            let files = fs::read_dir(&folder).expect("a folder").flatten();
            let mut names: Vec<_> = files
                .map(|file| file.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort_unstable();
            names
        };
        put("a", 30, 90_000_000);
        put("b", 20, 90_000_000);
        put("c", 10, 20_000_000);
        cache.tidy();
        assert_eq!(left(), ["a.scan", "b.scan", "c.scan"]);
        put("d", 5, 90_000_000);
        cache.tidy();
        assert_eq!(left(), ["b.scan", "c.scan", "d.scan"]);
        // The last one stays whatever its size.
        put("e", 0, MOST_BYTES * 2);
        cache.tidy();
        assert_eq!(left(), ["e.scan"]);
        fs::remove_dir_all(&folder).expect("it was mine");
    }
}
