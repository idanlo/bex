//! Moves, copies and deletes through the standard library.

use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    ops::ControlFlow,
};

use bex_core::{
    backend::{Meta, Sink, WriteOpts},
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::JobCtl,
    path::LocalPath,
};

use crate::{FastOps, PARTIAL_SUFFIX};

/// [`FastOps`] for every system but Windows: for tests, and for working on the UI on a Mac.
pub struct StdFileOps;

fn exists(path: &LocalPath) -> bool {
    fs::symlink_metadata(path.to_path_buf()).is_ok()
}

fn taken() -> Error {
    ErrorKind::AlreadyExists.into()
}

pub fn partial_of(to: &LocalPath) -> Result<LocalPath> {
    let name = to
        .file_name()
        .ok_or_else(|| Error::from(ErrorKind::Other))?;
    let name = format!("{}{PARTIAL_SUFFIX}", name.display());
    to.parent()
        .and_then(|folder| folder.join(name.as_str()))
        .ok_or_else(|| ErrorKind::Other.into())
}

/// Refuses a read-only item, which only Windows does by itself.
pub fn check_writable(path: &LocalPath) -> Result<()> {
    let about = fs::symlink_metadata(path.to_path_buf());
    if about.is_ok_and(|about| !about.is_symlink() && about.permissions().readonly()) {
        return Err(Error::because(Reason::ReadOnly));
    }
    Ok(())
}

pub fn rename(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    // Not one step, unlike on Windows. Good enough for tests. Changing only the case of a name is not a collision.
    if !replace && exists(to) && !from.is_same(to) {
        return Err(taken());
    }
    if replace {
        check_writable(to)?;
    }
    Ok(fs::rename(from.to_path_buf(), to.to_path_buf())?)
}

pub fn delete(path: &LocalPath) -> Result<()> {
    let path = path.to_path_buf();
    if fs::symlink_metadata(&path)?.is_dir() {
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn set_times(file: &File, modified: Time) -> io::Result<()> {
    match modified.to_system_time() {
        Some(time) => file.set_times(FileTimes::new().set_modified(time)),
        None => Ok(()),
    }
}

/// Everything but the creation time and what only Windows has.
pub fn set_meta(path: &LocalPath, meta: &Meta) -> Result<()> {
    let path = path.to_path_buf();
    let about = fs::symlink_metadata(&path)?;
    if about.is_symlink() {
        return Ok(()); // opening it would change what it leads to
    }
    // Before the attributes: afterwards it may not be opened for writing. A folder can be opened for reading only.
    if let Some(time) = meta.modified {
        let mut open = OpenOptions::new();
        open.read(about.is_dir()).write(!about.is_dir());
        set_times(&open.open(&path)?, time)?;
    }
    // On a folder this would mean that nothing can be put in or taken out.
    if let Some(attrs) = meta.attrs.filter(|_| !about.is_dir()) {
        let mut permissions = about.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // what the caller wants
        permissions.set_readonly(attrs.contains(Attrs::READ_ONLY));
        fs::set_permissions(&path, permissions)?;
    }
    Ok(())
}

impl FastOps for StdFileOps {
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        rename(from, to, replace)
    }

    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let mut source = File::open(from.to_path_buf())?;
        let about = source.metadata()?;
        let options = WriteOpts {
            replace,
            size_hint: Some(about.len()),
            modified: about.modified().ok().map(Time::from),
        };
        let mut sink = Box::new(FileSink::create(to, &options)?);
        let mut buffer = vec![0; 256 * 1024];
        let mut done = 0;
        loop {
            job.checkpoint()?;
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            sink.write_all(&buffer[..count])?;
            done += count as u64;
            if progress(done).is_break() {
                return Err(Error::cancelled());
            }
        }
        if let Some(file) = &sink.file {
            file.set_permissions(about.permissions())?;
        }
        sink.commit()
    }

    fn copy_link(&self, from: &LocalPath, to: &LocalPath) -> Result<()> {
        let leads_to = fs::read_link(from.to_path_buf())?;
        #[cfg(unix)]
        return Ok(std::os::unix::fs::symlink(leads_to, to.to_path_buf())?);
        #[cfg(not(unix))]
        {
            let _ = (leads_to, to);
            Err(Error::unsupported())
        }
    }

    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        Ok(fs::symlink_metadata(path.to_path_buf())?.is_symlink())
    }

    fn delete(&self, path: &LocalPath) -> Result<()> {
        delete(path)
    }

    fn delete_original(&self, path: &LocalPath, known: &Entry, copy: &LocalPath) -> Result<()> {
        let about = |path: &LocalPath| fs::symlink_metadata(path.to_path_buf());
        let now = about(path)?;
        // Not `NotFound`, which would read as if the file itself had gone.
        let copied = about(copy).map_err(|_| Error::from(ErrorKind::Changed))?;
        if self.is_same(path, copy)? {
            return Err(taken());
        }
        let modified = |about: &fs::Metadata| about.modified().ok().map(Time::from);
        let is_known = modified(&now) == Some(known.modified) && now.len() == known.size;
        if now.len() != copied.len() || modified(&now) != modified(&copied) && !is_known {
            return Err(ErrorKind::Changed.into());
        }
        delete(path)
    }

    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        Ok(fs::canonicalize(a.to_path_buf())? == fs::canonicalize(b.to_path_buf())?)
    }

    fn is_inside(&self, place: &LocalPath, folder: &LocalPath) -> Result<bool> {
        let folder = fs::canonicalize(folder.to_path_buf())?;
        Ok(fs::canonicalize(place.to_path_buf())?.starts_with(folder))
    }
}

/// Writes a new file under another name and gives it its own on `commit`.
pub struct FileSink {
    file: Option<File>,
    partial: LocalPath,
    to: LocalPath,
    options: WriteOpts,
}

impl FileSink {
    pub fn create(to: &LocalPath, options: &WriteOpts) -> Result<Self> {
        if !options.replace && exists(to) {
            return Err(taken());
        }
        check_writable(to)?;
        let partial = partial_of(to)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(partial.to_path_buf())?;
        Ok(Self {
            file: Some(file),
            partial,
            to: to.clone(),
            options: options.clone(),
        })
    }

    fn file(&mut self) -> io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("the file is closed"))
    }
}

impl Write for FileSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.file()?.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for FileSink {
    fn commit(mut self: Box<Self>) -> Result<()> {
        let modified = self.options.modified.unwrap_or_default();
        set_times(self.file()?, modified)?;
        self.file = None;
        rename(&self.partial, &self.to, self.options.replace)?;
        self.partial = self.to.clone(); // nothing left to clean up
        Ok(())
    }
}

impl Drop for FileSink {
    fn drop(&mut self) {
        if self.partial != self.to {
            let _ = fs::remove_file(self.partial.to_path_buf());
        }
    }
}
