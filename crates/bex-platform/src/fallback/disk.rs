//! Disks through the standard library.

use std::{
    fs, io,
    io::{Read, Seek, SeekFrom},
    ops::{ControlFlow, Range},
    time::SystemTime,
};

use bex_core::{
    backend::{Backend, Caps, Meta, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, FileId, Kind, Time},
    error::{Error, Result},
    job::Cancel,
    location::Location,
    name::Name,
    path::LocalPath,
};

use super::file_ops;

/// Disks through `std::fs`, one system call per file. For tests and for the Mac.
pub struct StdDisk {
    root: LocalPath,
}

const BATCH: usize = 256;

impl StdDisk {
    /// The disk with this root.
    pub fn new(root: LocalPath) -> Self {
        Self { root }
    }

    /// Lists a folder one item at a time: see the one for Windows. Here the entries have ids as well, for telling hard
    /// links.
    #[cfg_attr(windows, allow(dead_code))] // `LocalBackend` is another type there
    pub fn list_each(
        &self,
        at: &Location,
        _: &mut Vec<u64>,
        cancel: &Cancel,
        found: &mut dyn FnMut(Entry),
    ) -> Result<()> {
        for item in fs::read_dir(path(at)?.to_path_buf()).map_err(|e| Error::from(e).at(at))? {
            cancel.check()?;
            let item = item.map_err(|e| Error::from(e).at(at))?;
            let Ok(about) = item.metadata() else { continue };
            found(Entry {
                id: id(&about),
                ..entry(Name::from_os(&item.file_name()), &about)
            });
        }
        Ok(())
    }

    /// The same, since the numbers that systems other than Windows give are always right.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn list_usage(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>,
        cancel: &Cancel,
        found: &mut dyn FnMut(Entry),
    ) -> Result<()> {
        self.list_each(at, buffer, cancel, found)
    }

    /// One item as [`list_usage`](Self::list_usage) gives it.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn stat_usage(&self, at: &Location) -> Result<Entry> {
        self.stat(at)
    }
}

fn path(at: &Location) -> Result<&LocalPath> {
    at.local().ok_or_else(Error::unsupported)
}

fn time(result: io::Result<SystemTime>) -> Time {
    let Ok(time) = result else {
        return Time::UNKNOWN;
    };
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => Time::from_unix(after.as_secs() as i64, after.subsec_nanos()),
        Err(before) => Time::from_unix(-(before.duration().as_secs_f64().ceil() as i64), 0),
    }
}

#[cfg(unix)]
fn allocated(about: &fs::Metadata) -> Option<u64> {
    Some(std::os::unix::fs::MetadataExt::blocks(about) * 512)
}

#[cfg(not(unix))]
fn allocated(_: &fs::Metadata) -> Option<u64> {
    None // the standard library doesn't say
}

#[cfg(unix)]
fn id(about: &fs::Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    Some(FileId::new(
        (about.dev() as u128) << 64 | about.ino() as u128,
    ))
}

#[cfg(not(unix))]
fn id(_: &fs::Metadata) -> Option<FileId> {
    None
}

/// `about` describes the item itself, not what a link leads to.
fn entry(name: Name, about: &fs::Metadata) -> Entry {
    let mut attrs = Attrs::empty();
    attrs.set(Attrs::HIDDEN, name.as_bytes().starts_with(b"."));
    attrs.set(Attrs::READ_ONLY, about.permissions().readonly());
    attrs.set(Attrs::LINK, about.is_symlink());
    let folder = about.is_dir();
    Entry {
        kind: if folder { Kind::Folder } else { Kind::File },
        size: if folder { 0 } else { about.len() },
        modified: time(about.modified()),
        created: time(about.created()),
        attrs,
        allocated: allocated(about).filter(|_| !folder),
        ..Entry::new(name, Kind::File)
    }
}

impl Backend for StdDisk {
    fn caps(&self) -> Caps {
        Caps {
            real_paths: true,
            rename: true,
            set_times: true,
            write: true,
            ..Caps::default()
        }
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mut up = at.local().cloned();
            while let Some(path) = up {
                if let Ok(about) = fs::symlink_metadata(path.to_path_buf()) {
                    return VolumeKey::new(format!("disk:{}", about.dev()));
                }
                up = path.parent();
            }
        }
        VolumeKey::new(format!(
            "disk:{}",
            at.local()
                .map_or_else(|| self.root.clone(), LocalPath::root)
        ))
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        let folder = path(at)?;
        let mut batch = Vec::with_capacity(BATCH);
        for item in fs::read_dir(folder.to_path_buf()).map_err(|e| Error::from(e).at(at))? {
            cancel.check()?;
            let item = item.map_err(|e| Error::from(e).at(at))?;
            // An item that was deleted since is left out.
            let Ok(about) = item.metadata() else { continue };
            batch.push(entry(Name::from_os(&item.file_name()), &about));
            if batch.len() == BATCH
                && sink(std::mem::replace(&mut batch, Vec::with_capacity(BATCH))).is_break()
            {
                return Ok(());
            }
        }
        if !batch.is_empty() {
            let _ = sink(batch);
        }
        Ok(())
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let path = path(at)?;
        let about = fs::symlink_metadata(path.to_path_buf()).map_err(|e| Error::from(e).at(at))?;
        let mut entry = entry(path.name_or_root(), &about);
        if path.is_root() {
            entry.kind = Kind::Drive;
        }
        Ok(entry)
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        let mut file =
            fs::File::open(path(at)?.to_path_buf()).map_err(|e| Error::from(e).at(at))?;
        let Some(range) = range else {
            return Ok(Box::new(file));
        };
        file.seek(SeekFrom::Start(range.start))
            .map_err(|e| Error::from(e).at(at))?;
        Ok(Box::new(file.take(range.end.saturating_sub(range.start))))
    }

    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        let sink = file_ops::FileSink::create(path(at)?, options).map_err(|e| e.at(at))?;
        Ok(Box::new(sink))
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        fs::create_dir(path(at)?.to_path_buf()).map_err(|e| Error::from(e).at(at))
    }

    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        file_ops::set_meta(path(at)?, meta).map_err(|e| e.at(at))
    }

    fn delete(&self, at: &Location) -> Result<()> {
        let path = path(at)?;
        file_ops::check_writable(path)
            .and_then(|()| file_ops::delete(path))
            .map_err(|e| e.at(at))
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        let mut failed = Vec::new();
        for item in items {
            self.delete_tree(item, cancel, progress, &mut failed)?;
        }
        Ok(failed)
    }

    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        file_ops::rename(path(from)?, path(to)?, replace).map_err(|e| e.at(from))
    }
}

impl StdDisk {
    /// Deletes an item with everything in it, but not what links in it lead to.
    fn delete_tree(
        &self,
        at: &Location,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
        failed: &mut Vec<(Location, Error)>,
    ) -> Result<()> {
        cancel.check()?;
        let before = failed.len();
        let is_folder = |entry: &Entry| entry.kind.is_container() && !entry.attrs.is_link();
        if self.stat(at).is_ok_and(|entry| is_folder(&entry)) {
            let mut inside = Vec::new();
            let listed = self.list(at, cancel, &mut |batch| {
                inside.extend(batch);
                ControlFlow::Continue(())
            });
            match listed {
                Err(e) if e.is_cancelled() => return Err(e),
                Err(e) => failed.push((at.clone(), e)),
                Ok(()) => {}
            }
            for entry in inside {
                if let Some(child) = at.child(&entry.name, entry.kind) {
                    self.delete_tree(&child, cancel, progress, failed)?;
                }
            }
        }
        if failed.len() > before {
            return Ok(()); // it is not empty, and the reason is known
        }
        match self.delete(at) {
            Ok(()) if progress(1, at).is_break() => return Err(Error::cancelled()),
            Ok(()) => {}
            Err(e) => failed.push((at.clone(), e)),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::error::{ErrorKind, Reason};

    #[test]
    fn lists_reads_and_creates() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("a.txt"), "0123456789").unwrap();
        fs::write(temp.path().join(".hidden"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("nowhere", temp.path().join("link")).unwrap();
        let folder = Location::Local(LocalPath::from_path(temp.path()).unwrap());
        let disk = StdDisk::new(folder.local().unwrap().root());
        let at = |name: &str| folder.child(name, Kind::File).unwrap();

        disk.create_dir(&at("new")).unwrap();
        assert_eq!(
            disk.create_dir(&at("new")).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            disk.create_dir(&at("x").child("y", Kind::File).unwrap())
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );

        let mut all = Vec::new();
        disk.list(&folder, &Cancel::new(), &mut |batch| {
            all.extend(batch);
            ControlFlow::Continue(())
        })
        .unwrap();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = all.iter().map(|e| e.name.display().into_owned()).collect();
        assert_eq!(
            names,
            if cfg!(unix) {
                &[".hidden", "a.txt", "link", "new"][..]
            } else {
                &[".hidden", "a.txt", "new"]
            }
        );
        assert!(all[0].attrs.contains(Attrs::HIDDEN));
        assert_eq!((all[1].kind, all[1].size), (Kind::File, 10));
        assert!(Time::now().since(all[1].modified).as_secs() < 60);
        assert_eq!(disk.stat(&at("a.txt")).unwrap(), all[1]);
        assert_eq!(all.last().unwrap().kind, Kind::Folder);

        let mut text = String::new();
        disk.open_read(&at("a.txt"), Some(3..6))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "345");
        assert_eq!(disk.volume(&at("a.txt")), disk.volume(&at("not there yet")));

        let mut usage = Vec::new();
        let mut add = |entry| usage.push(entry);
        disk.list_usage(&folder, &mut Vec::new(), &Cancel::new(), &mut add)
            .unwrap();
        usage.sort_by(|a: &Entry, b| a.name.cmp(&b.name));
        assert_eq!(usage.len(), all.len());
        assert_eq!(usage[1].id.is_some(), cfg!(unix));
        let takes_its_size = usage[1].allocated.is_some_and(|bytes| bytes >= 10);
        assert_eq!(takes_its_size, cfg!(unix));
        for (usage, listed) in usage.iter().zip(&all) {
            assert_eq!(
                &Entry {
                    id: None,
                    ..usage.clone()
                },
                listed
            );
        }

        let missing = disk
            .list(&at("nope"), &Cancel::new(), &mut |_| {
                ControlFlow::Continue(())
            })
            .unwrap_err();
        assert_eq!(
            (missing.kind(), missing.location()),
            (ErrorKind::NotFound, Some(&at("nope")))
        );
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(
            disk.list(&folder, &cancel, &mut |_| ControlFlow::Continue(()))
                .unwrap_err()
                .is_cancelled()
        );
    }

    #[test]
    fn writes_renames_and_deletes() {
        let temp = tempfile::tempdir().unwrap();
        let folder = Location::Local(LocalPath::from_path(temp.path()).unwrap());
        let disk = StdDisk::new(folder.local().unwrap().root());
        let at = |name: &str| folder.child(name, Kind::File).unwrap();
        let write = |name: &str, text: &str, replace: bool| {
            let options = WriteOpts {
                replace,
                modified: Some(Time::from_unix(1_000_000_000, 0)),
                ..Default::default()
            };
            let mut sink = disk.open_write(&at(name), &options)?;
            io::Write::write_all(&mut sink, text.as_bytes())?;
            sink.commit()
        };
        let names = || {
            let mut names: Vec<_> = fs::read_dir(temp.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        write("a", "one", false).unwrap();
        assert_eq!(
            disk.stat(&at("a")).unwrap().modified.unix_seconds(),
            Some(1_000_000_000)
        );
        assert_eq!(
            write("a", "two", false).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        write("a", "three", true).unwrap();
        drop(disk.open_write(&at("b"), &WriteOpts::default()).unwrap());
        assert_eq!(names(), ["a"]);
        assert_eq!(fs::read(temp.path().join("a")).unwrap(), b"three");

        write("b", "", false).unwrap();
        assert_eq!(
            disk.rename(&at("a"), &at("b"), false).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        disk.rename(&at("a"), &at("b"), true).unwrap();
        disk.create_dir(&at("d")).unwrap();
        disk.rename(&at("b"), &at("d").child("b", Kind::File).unwrap(), false)
            .unwrap();
        assert!(disk.delete(&at("d")).is_err());
        let mut gone = 0;
        let failed = disk
            .delete_many(&[at("d"), at("nope")], &Cancel::new(), &mut |count, _| {
                gone += count;
                ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!((failed.len(), failed[0].1.kind()), (1, ErrorKind::NotFound));
        assert_eq!((gone, names().len()), (2, 0));

        write("r", "old", false).unwrap();
        let read_only = |on| Meta {
            attrs: Some(if on { Attrs::READ_ONLY } else { Attrs::empty() }),
            ..Meta::default()
        };
        disk.set_meta(&at("r"), &read_only(true)).unwrap();
        for refused in [write("r", "new", true), disk.delete(&at("r"))] {
            assert_eq!(refused.unwrap_err().reason(), Some(Reason::ReadOnly));
        }
        disk.set_meta(&at("r"), &read_only(false)).unwrap();
        write("r", "new", true).unwrap();
        disk.delete(&at("r")).unwrap();
    }
}
