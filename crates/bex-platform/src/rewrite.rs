//! New content for a file that stays the same file to everybody who looks at it.

use bex_core::{backend::Sink, error::Result, path::LocalPath};

/// Writes a file anew. It keeps who may read and change it, its attributes, when it was created, and its other streams.
///
/// [`open_write`](bex_core::backend::Backend::open_write) makes a new file in the place of the old one, which gets the
/// permissions of the folder: right for a download, wrong for somebody's document that not everybody may read. This is
/// for programs that change a file. `size` is how long the new content will be, as far as it is known. Blocks.
///
/// - The old file is there until the new one is complete and on the disk. A sink that is dropped leaves nothing behind.
/// - The permissions are there before the first byte is. Where they can't be carried over, this fails with
///   `AccessDenied` rather than letting more people read the file. A disk that has none, such as a USB stick, is fine.
/// - The same for a file that Windows has encrypted: it is encrypted again, for this person, or this fails.
/// - The date of the last change is now. The owner is whoever writes, as with every program that saves like this. A file
///   with a second name (a hard link) is no longer the same file as that one, and NTFS compression is not kept.
/// - A link itself would be replaced: pass what it leads to.
///
/// Fails with `Reason::ReadOnly`, `InUse` or `AccessDenied` before anything is written if the file can't be replaced.
pub fn rewrite(file: &LocalPath, size: u64) -> Result<Box<dyn Sink>> {
    #[cfg(windows)]
    return Ok(Box::new(crate::win::rewrite::Rewrite::begin(file, size)?));
    #[cfg(not(windows))]
    return Ok(Box::new(plain::Rewrite::begin(file, size)?));
}

/// Reads what Windows has about the permissions of a file.
#[cfg(any(windows, test))]
pub(crate) mod dacl {
    /// `SE_DACL_PRESENT` and its neighbours, in the second field of a security descriptor.
    const PRESENT: u16 = 0x0004;
    const AUTO_INHERIT_REQ: u16 = 0x0100;
    const AUTO_INHERITED: u16 = 0x0400;
    const PROTECTED: u16 = 0x1000;
    /// On an entry: it came from the folder.
    const INHERITED: u8 = 0x10;

    /// Who may do what with a file, in the order in which Windows asks.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Dacl {
        /// Changes of the folder don't reach it.
        is_protected: bool,
        /// `None`: everybody may do everything. That is not the same as an empty list, with which nobody may.
        entries: Option<Vec<Entry>>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Entry {
        kind: u8,
        flags: u8,
        /// The rights and whom they are for.
        rest: Vec<u8>,
    }

    impl Dacl {
        /// From a security descriptor in one piece. `None` if it makes no sense.
        pub fn parse(descriptor: &[u8]) -> Option<Self> {
            let u16_at = |at: usize| {
                let bytes = descriptor.get(at..)?.first_chunk::<2>()?;
                Some(u16::from_le_bytes(*bytes))
            };
            let control = u16_at(2)?;
            let at = u32::from_le_bytes(*descriptor.get(16..)?.first_chunk()?) as usize;
            let is_protected = control & PROTECTED != 0;
            if control & PRESENT == 0 || at == 0 {
                return Some(Self {
                    is_protected,
                    entries: None,
                });
            }
            let count = u16_at(at.checked_add(4)?)?;
            let mut at = at + 8;
            let mut entries = Vec::new();
            for _ in 0..count {
                let size = u16_at(at + 2)? as usize;
                let entry = descriptor.get(at..at.checked_add(size)?)?;
                let &[kind, flags, _, _, ref rest @ ..] = entry else {
                    return None;
                };
                entries.push(Entry {
                    kind,
                    flags,
                    rest: rest.to_vec(),
                });
                at += size;
            }
            Some(Self {
                is_protected,
                entries: Some(entries),
            })
        }

        /// Whether the same people may do the same. Where an entry came from makes no difference to that.
        pub fn lets_the_same(&self, other: &Self) -> bool {
            let entries = |dacl: &Self| {
                let mut entries = dacl.entries.clone();
                for entry in entries.iter_mut().flatten() {
                    entry.flags &= !INHERITED;
                }
                entries
            };
            entries(self) == entries(other)
        }
    }

    /// Windows forgets that entries came from the folder unless it is asked to keep that.
    pub fn keep_inherited(descriptor: &mut [u8]) {
        if let Some(control) = descriptor.get_mut(2..4) {
            let mut bits = u16::from_le_bytes([control[0], control[1]]);
            if bits & AUTO_INHERITED != 0 {
                bits |= AUTO_INHERIT_REQ;
            }
            control.copy_from_slice(&bits.to_le_bytes());
        }
    }
}

/// For tests and development on the Mac.
#[cfg(not(windows))]
mod plain {
    use std::{
        fs::{self, File},
        io::{self, Write},
    };

    use bex_core::{
        backend::Sink,
        error::{Error, Reason, Result},
        path::LocalPath,
    };

    use crate::fast_ops::partial_of;

    pub struct Rewrite {
        file: File,
        partial: LocalPath,
        to: LocalPath,
        is_done: bool,
    }

    impl Rewrite {
        pub fn begin(to: &LocalPath, _: u64) -> Result<Self> {
            let about = fs::symlink_metadata(to.to_path_buf())?;
            if !about.is_file() {
                return Err(Error::unsupported());
            }
            if about.permissions().readonly() {
                return Err(Error::because(Reason::ReadOnly));
            }
            let partial = partial_of(to)?;
            let sink = Self {
                file: File::create_new(partial.to_path_buf())?,
                partial,
                to: to.clone(),
                is_done: false,
            };
            sink.file.set_permissions(about.permissions())?;
            Ok(sink)
        }
    }

    impl Write for Rewrite {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.file.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(()) // nothing is buffered here
        }
    }

    impl Sink for Rewrite {
        fn commit(mut self: Box<Self>) -> Result<()> {
            self.file.sync_all()?;
            fs::rename(self.partial.to_path_buf(), self.to.to_path_buf())?;
            self.is_done = true;
            Ok(())
        }
    }

    impl Drop for Rewrite {
        fn drop(&mut self) {
            if !self.is_done {
                let _ = fs::remove_file(self.partial.to_path_buf());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Write as _};

    use bex_core::error::Reason;

    use super::{dacl::*, *};

    fn at(folder: &tempfile::TempDir, name: &str) -> LocalPath {
        LocalPath::from_path(&folder.path().join(name)).unwrap()
    }

    fn names(folder: &tempfile::TempDir) -> usize {
        fs::read_dir(folder.path()).unwrap().count()
    }

    #[test]
    fn the_old_file_is_there_until_the_new_one_is_complete() {
        let folder = tempfile::tempdir().unwrap();
        let file = at(&folder, "a.mp3");
        fs::write(file.to_path_buf(), "old").unwrap();
        let mut sink = rewrite(&file, 3).unwrap();
        sink.write_all(b"new").unwrap();
        assert_eq!(fs::read(file.to_path_buf()).unwrap(), b"old");
        drop(sink);
        assert_eq!(fs::read(file.to_path_buf()).unwrap(), b"old");
        assert_eq!(names(&folder), 1);
        let mut sink = rewrite(&file, 3).unwrap();
        sink.write_all(b"new").unwrap();
        sink.commit().unwrap();
        assert_eq!(fs::read(file.to_path_buf()).unwrap(), b"new");
        assert_eq!(names(&folder), 1);
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)] // a file in a folder of its own, which has to be deleted
    fn what_is_read_only_or_missing_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let file = at(&folder, "a.mp3");
        assert!(rewrite(&file, 3).is_err());
        fs::write(file.to_path_buf(), "old").unwrap();
        let mut permissions = fs::metadata(file.to_path_buf()).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(file.to_path_buf(), permissions.clone()).unwrap();
        let refused = rewrite(&file, 3).err().unwrap();
        permissions.set_readonly(false);
        fs::set_permissions(file.to_path_buf(), permissions).unwrap();
        assert_eq!(refused.reason(), Some(Reason::ReadOnly));
        assert_eq!(names(&folder), 1);
    }

    /// A descriptor with only a list in it: each entry is its kind, its flags and four bytes of rights.
    fn descriptor(control: u16, entries: &[(u8, u8, u32)]) -> Vec<u8> {
        let mut out = vec![1, 0];
        out.extend(control.to_le_bytes());
        out.extend([0; 12]);
        out.extend(20u32.to_le_bytes());
        out.extend([2, 0, 0, 0]);
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend([0, 0]);
        for (kind, flags, rights) in entries {
            out.extend([*kind, *flags, 8, 0]);
            out.extend(rights.to_le_bytes());
        }
        out
    }

    #[test]
    fn permissions_are_compared_by_what_they_let_people_do() {
        let dacl = |control, entries: &[_]| Dacl::parse(&descriptor(control, entries)).unwrap();
        let from_folder = dacl(0x0404, &[(0, 0x10, 7), (1, 0, 9)]);
        let own = dacl(0x1004, &[(0, 0, 7), (1, 0, 9)]);
        assert_ne!(from_folder, own);
        assert!(from_folder.lets_the_same(&own));
        for other in [
            dacl(4, &[(0, 0, 7)]),
            dacl(4, &[(1, 0, 9), (0, 0, 7)]),
            dacl(4, &[(0, 0, 8), (1, 0, 9)]),
            dacl(4, &[]),
            dacl(0, &[]), // everybody may do everything
        ] {
            assert!(!own.lets_the_same(&other), "{other:?}");
        }
        assert!(!dacl(4, &[]).lets_the_same(&dacl(0, &[])));
    }

    #[test]
    fn what_makes_no_sense_is_no_permission() {
        let whole = descriptor(4, &[(0, 0, 7), (0, 0, 8)]);
        assert!(Dacl::parse(&whole).is_some());
        for length in 0..whole.len() {
            assert_eq!(Dacl::parse(&whole[..length]), None, "{length}");
        }
        let mut far = whole.clone();
        far[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Dacl::parse(&far), None);
        let mut no_length = whole;
        no_length[30] = 0;
        assert_eq!(Dacl::parse(&no_length), None);
    }

    #[test]
    fn what_came_from_the_folder_is_still_known_to() {
        for (before, after) in [(0x0404, 0x0504), (0x1004, 0x1004)] {
            let mut bytes = descriptor(before, &[]);
            keep_inherited(&mut bytes);
            assert_eq!(bytes, descriptor(after, &[]));
        }
    }
}
