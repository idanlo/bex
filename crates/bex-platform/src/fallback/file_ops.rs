//! Moves, copies and deletes through the standard library.

use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    ops::ControlFlow,
};

use bex_core::{
    backend::{Sink, WriteOpts},
    entry::{Attrs, Time},
    error::{Error, ErrorKind, Result},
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

pub fn rename(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    // Not one step, unlike on Windows. Good enough for tests. Changing only the case of a name is not a collision.
    if !replace && exists(to) && !from.is_same(to) {
        return Err(taken());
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

    fn finish_folder(&self, folder: &LocalPath, modified: Time, _: Attrs) -> Result<()> {
        Ok(set_times(&File::open(folder.to_path_buf())?, modified)?)
    }

    fn delete(&self, path: &LocalPath) -> Result<()> {
        delete(path)
    }

    fn set_read_only(&self, path: &LocalPath, on: bool) -> Result<()> {
        let path = path.to_path_buf();
        let mut permissions = fs::metadata(&path)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // what the caller wants
        permissions.set_readonly(on);
        Ok(fs::set_permissions(path, permissions)?)
    }

    fn real_path(&self, path: &LocalPath) -> Result<LocalPath> {
        let found = fs::canonicalize(path.to_path_buf())?;
        LocalPath::from_path(&found).ok_or_else(|| ErrorKind::Other.into())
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
