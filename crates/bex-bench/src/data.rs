//! The one folder that the kit writes to, and the test data in it, made from a fixed seed.

use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    thread,
    time::{Duration, SystemTime},
};

use crate::{Fail, stop};

/// The same number gives the same files with the same names, sizes, dates and contents.
pub const SEED: u64 = 20_261_224;
/// Says that a folder is the kit's own. Without this file in it nothing is ever deleted.
const MARK: &str = "This folder belongs to BexBench.txt";
const MARK_TEXT: &str = "The Bex benchmark made this folder and deletes what is in it.\r\n\
    Do not keep anything here. If no benchmark is running you can delete the whole folder.\r\n";

/// How much is made.
#[derive(Clone, Copy, Debug)]
pub struct Amounts {
    /// Files in each of the three folders that are opened.
    pub folders: [usize; 3],
    /// Small files that are copied.
    pub small_files: usize,
    /// The large file that is copied, in MB.
    pub large_mb: u64,
    /// Small files that are packed.
    pub zip_files: usize,
    /// The large file that is packed, in MB.
    pub zip_mb: u64,
}

impl Amounts {
    pub const NORMAL: Self = Self {
        folders: [1_000, 10_000, 100_000],
        small_files: 5_000,
        large_mb: 1024,
        zip_files: 2_000,
        zip_mb: 256,
    };
    pub const SMALL: Self = Self {
        folders: [1_000, 10_000, 100_000],
        small_files: 5_000,
        large_mb: 256,
        zip_files: 1_000,
        zip_mb: 64,
    };
    pub const QUICK: Self = Self {
        folders: [1_000, 10_000, 100_000],
        small_files: 2_000,
        large_mb: 256,
        zip_files: 500,
        zip_mb: 32,
    };

    /// What has to be free for it, in bytes: the data, one copy of the largest part, and some air.
    pub fn room(&self) -> u64 {
        ((self.large_mb * 2 + self.zip_mb * 4 + 700) << 20) * 5 / 4
    }
}

/// The kit's own folder.
#[derive(Clone, Debug)]
pub struct Home(PathBuf);

impl Home {
    /// Makes the folder, or takes one that an earlier run made. Refuses one that is somebody else's.
    pub fn at(path: &Path) -> Result<Self, Fail> {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(Fail::new(
                "the folder for the test data must be a whole path without \"..\"",
            ));
        }
        let failed =
            |e: io::Error| Fail::new(format!("the folder for the test data can't be made: {e}"));
        match fs::symlink_metadata(path) {
            Ok(there) if !there.is_dir() || is_link(&there) => {
                return Err(Fail::new(
                    "the folder for the test data is a file or a link",
                ));
            }
            Ok(_) => {
                let empty = fs::read_dir(path).map_err(failed)?.next().is_none();
                if !empty && !path.join(MARK).is_file() {
                    return Err(Fail::new(
                        "the folder for the test data exists and has files of somebody else in it. Nothing was changed",
                    ));
                }
            }
            Err(_) => fs::create_dir_all(path).map_err(failed)?,
        }
        fs::write(path.join(MARK), MARK_TEXT).map_err(failed)?;
        Ok(Self(path.into()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Whether something may be deleted: it is below this folder, this folder is marked as the kit's own, and no link
    /// on the way leads out of it.
    pub fn owns(&self, path: &Path) -> bool {
        let Ok(rest) = path.strip_prefix(&self.0) else {
            return false;
        };
        if rest.as_os_str().is_empty() || !self.0.join(MARK).is_file() {
            return false;
        }
        let mut at = self.0.clone();
        for part in rest.components() {
            let Component::Normal(part) = part else {
                return false;
            };
            // The last part itself may be a link: deleting it leaves alone what it leads to.
            if fs::symlink_metadata(&at).is_ok_and(|there| is_link(&there)) {
                return false;
            }
            at.push(part);
        }
        true
    }

    /// Deletes a file or a folder of the kit, with a few threads because there can be a hundred thousand files.
    pub fn delete(&self, path: &Path) -> Result<(), Fail> {
        if !self.owns(path) {
            return Err(Fail::new(
                "refused to delete something outside the kit's own folder",
            ));
        }
        let Ok(there) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        let mut last = Ok(());
        // A virus scanner or a program that has just ended can hold a file for a moment.
        for attempt in 0..12 {
            last = if there.is_dir() && !is_link(&there) {
                delete_folder(path)
            } else {
                fs::remove_file(path)
            };
            if fs::symlink_metadata(path).is_err() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100 * (attempt + 1)));
        }
        let why = last
            .err()
            .map_or_else(|| "it is still there".into(), |e| e.to_string());
        Err(Fail::new(format!("test data could not be deleted: {why}")))
    }

    /// Deletes everything the kit made in here, and the folder itself if nothing else is in it.
    pub fn remove(&self, keep: &[&str]) -> Result<(), Fail> {
        let mut result = Ok(());
        let Ok(items) = fs::read_dir(&self.0) else {
            return Ok(());
        };
        let mut kept = false;
        for item in items.flatten() {
            let name = item.file_name();
            if name == MARK {
                continue;
            }
            if keep.iter().any(|keep| name == *keep) {
                kept = true;
                continue;
            }
            if let Err(e) = self.delete(&item.path()) {
                result = Err(e);
            }
        }
        if !kept && result.is_ok() {
            let _ = fs::remove_file(self.0.join(MARK));
            // Only works when it is empty.
            let _ = fs::remove_dir(&self.0);
        }
        result
    }
}

#[cfg(windows)]
fn is_link(there: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    there.is_symlink() || there.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(there: &fs::Metadata) -> bool {
    there.is_symlink()
}

fn delete_folder(path: &Path) -> io::Result<()> {
    let files: Vec<PathBuf> = fs::read_dir(path)?
        .flatten()
        .filter(|item| item.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|item| item.path())
        .collect();
    if files.len() > 500 {
        in_parallel(files.len(), |i| {
            let _ = fs::remove_file(&files[i]);
            Ok(())
        })?;
    }
    fs::remove_dir_all(path) // does not follow links
}

/// Runs numbered jobs on a few threads, and gives the first error.
fn in_parallel(count: usize, job: impl Fn(usize) -> io::Result<()> + Sync) -> io::Result<()> {
    let next = AtomicUsize::new(0);
    let threads = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 8);
    thread::scope(|scope| {
        let work = || {
            loop {
                let i = next.fetch_add(1, Relaxed);
                if i >= count {
                    return Ok(());
                }
                job(i)?;
            }
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running
            .into_iter()
            .map(|one| one.join().unwrap_or(Ok(())))
            .fold(Ok(()), io::Result::and)
    })
}

/// SplitMix64: small, known, and the same everywhere.
#[derive(Clone)]
pub struct Random(u64);

impl Random {
    /// The numbers for one file of one part of the data.
    pub fn new(part: u64, file: u64) -> Self {
        Self(
            SEED ^ part.wrapping_mul(0xd1b5_4a32_d192_ed03)
                ^ file.wrapping_mul(0xabc9_8388_fb8f_ac03),
        )
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

const WORDS: [&str; 32] = [
    "report", "invoice", "budget", "plan", "draft", "summary", "contract", "notes", "review",
    "minutes", "order", "stock", "project", "team", "market", "export", "backup", "sensor",
    "result", "sample", "design", "drawing", "letter", "offer", "price", "survey", "audit",
    "travel", "salary", "training", "service", "quality",
];
const ENDINGS: [&str; 6] = ["txt", "log", "csv", "dat", "xml", "ini"];

/// The name, the size and the date of a file in a folder that is opened and sorted.
fn listed_file(part: u64, i: usize) -> (String, u64, SystemTime) {
    let mut random = Random::new(part, i as u64);
    let word = |random: &mut Random| WORDS[random.below(32) as usize];
    // Numbers first and without zeros in front: the disk gives such names in another order (1, 10, 100) than a person
    // reads them (1, 2, 3), so a list is right only after it was sorted.
    let name = format!(
        "{} {} {}.{}",
        i + 1,
        word(&mut random),
        word(&mut random),
        ENDINGS[random.below(6) as usize]
    );
    // Most fit into the file table. One in two hundred is larger, so that the largest all differ in size.
    let size = if i.is_multiple_of(200) {
        4_096 + random.below(60_000)
    } else {
        1 + random.below(600)
    };
    // Five years up to 1 December 2026.
    let date = SystemTime::UNIX_EPOCH
        + Duration::from_secs(1_796_083_200 - random.below(5 * 365 * 86_400));
    (name, size, date)
}

/// A folder with this many files in it, all in one level.
pub fn make_listed(folder: &Path, files: usize) -> Result<(), Fail> {
    make(folder, || {
        in_parallel(files, |i| {
            interrupted()?;
            let (name, size, date) = listed_file(files as u64, i);
            let file = File::create_new(folder.join(name))?;
            file.set_len(size)?;
            file.set_modified(date)
        })
    })
}

/// Small files in subfolders of a hundred, 1 to 16 KB each.
pub fn make_small(folder: &Path, part: u64, files: usize, text: bool) -> Result<(), Fail> {
    make(folder, || {
        for i in 0..files.div_ceil(100) {
            fs::create_dir_all(folder.join(format!("folder {i:03}")))?;
        }
        in_parallel(files, |i| {
            interrupted()?;
            let mut random = Random::new(part, i as u64);
            let name = format!(
                "folder {:03}/{} {i:05}.{}",
                i / 100,
                WORDS[random.below(32) as usize],
                if text { "txt" } else { "bin" }
            );
            let size = 1_024 + random.below(15 * 1_024) as usize;
            fs::write(
                folder.join(name),
                if text {
                    words(&mut random, size)
                } else {
                    bytes(&mut random, size)
                },
            )
        })
    })
}

/// One large file: random bytes that no disk or packer makes smaller, or words that pack well.
pub fn make_large(folder: &Path, part: u64, megabytes: u64, text: bool) -> Result<(), Fail> {
    make(folder, || {
        let file = File::create_new(folder.join(if text { "large.txt" } else { "large.bin" }))?;
        let mut file = BufWriter::with_capacity(1 << 20, file);
        for i in 0..megabytes {
            interrupted()?;
            let mut random = Random::new(part, i);
            file.write_all(&if text {
                words(&mut random, 1 << 20)
            } else {
                bytes(&mut random, 1 << 20)
            })?;
        }
        file.into_inner()
            .map_err(io::IntoInnerError::into_error)?
            .sync_all()
    })
}

fn make(folder: &Path, work: impl FnOnce() -> io::Result<()>) -> Result<(), Fail> {
    fs::create_dir_all(folder)
        .and_then(|()| work())
        .map_err(|e| {
            if stop::asked() {
                Fail::stopped()
            } else {
                Fail::new(format!("the test data can't be made: {e}"))
            }
        })
}

fn interrupted() -> io::Result<()> {
    if stop::asked() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn bytes(random: &mut Random, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + 8);
    while out.len() < size {
        out.extend(random.next().to_le_bytes());
    }
    out.truncate(size);
    out
}

fn words(random: &mut Random, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size + 16);
    while out.len() < size {
        out.extend(WORDS[random.below(32) as usize].bytes());
        out.extend(if random.below(12) == 0 {
            "\r\n".bytes()
        } else {
            " ".bytes()
        });
        if random.below(4) == 0 {
            out.extend(random.below(100_000).to_string().bytes());
            out.push(b' ');
        }
    }
    out.truncate(size);
    out
}

/// Files and their bytes below a folder: to check that nothing is missing.
pub fn count(folder: &Path) -> (u64, u64) {
    let (mut files, mut size) = (0, 0);
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(folder).into_iter().flatten().flatten() {
            match item.metadata() {
                Ok(there) if there.is_dir() => folders.push(item.path()),
                Ok(there) => {
                    files += 1;
                    size += there.len();
                }
                Err(_) => {}
            }
        }
    }
    (files, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bex-bench-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn the_same_seed_gives_the_same_files() {
        assert_eq!(listed_file(1_000, 7), listed_file(1_000, 7));
        assert_ne!(listed_file(1_000, 7).0, listed_file(10_000, 7).0);
        assert_eq!(
            Random::new(1, 2).next(),
            6_195_070_611_664_793_774,
            "the data of published results changed"
        );
        let (a, b) = (temporary("a"), temporary("b"));
        for folder in [&a, &b] {
            make_listed(&folder.join("list"), 1_000).unwrap();
            make_small(&folder.join("small"), 4, 250, true).unwrap();
        }
        assert_eq!(count(&a), count(&b));
        assert_eq!(count(&a).0, 1_250);
        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn deletes_only_its_own() {
        let folder = temporary("home");
        let strange = temporary("strange");
        fs::create_dir_all(&strange).unwrap();
        fs::write(strange.join("a letter.txt"), "mine").unwrap();
        assert!(
            Home::at(&strange).is_err(),
            "a folder with files of somebody else"
        );
        assert_eq!(
            fs::read_dir(&strange).unwrap().count(),
            1,
            "nothing was added"
        );
        assert!(Home::at(Path::new("relative")).is_err());
        assert!(Home::at(&folder.join("..").join("x")).is_err());

        let home = Home::at(&folder).unwrap();
        make_listed(&home.join("list"), 700).unwrap();
        assert!(!home.owns(&folder) && !home.owns(&strange) && !home.owns(&folder.join("../x")));
        assert!(home.delete(&strange).is_err());
        assert!(strange.join("a letter.txt").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&strange, home.join("link")).unwrap();
            assert!(!home.owns(&home.join("link").join("a letter.txt")));
            home.delete(&home.join("link")).unwrap();
            assert!(
                strange.join("a letter.txt").exists(),
                "the link goes, what it leads to stays"
            );
        }
        fs::create_dir(home.join("results")).unwrap();
        home.remove(&["results"]).unwrap();
        assert!(home.join("results").exists() && !home.join("list").exists());
        let home = Home::at(&folder).unwrap();
        home.remove(&[]).unwrap();
        assert!(!folder.exists());
        fs::remove_dir_all(strange).unwrap();
    }
}
