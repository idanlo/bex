//! Looking at a file and deleting it through one handle, for [`crate::unfinished`].

use std::{
    fs::File,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, OwnedHandle},
    },
};

use bex_core::{
    error::{Error, Result},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::{GENERIC_WRITE, HANDLE},
    Storage::FileSystem::*,
};

use super::{disk, file_ops};
use crate::unfinished::{Found, has_only_zeros};

/// A file that nobody else has open, and nobody can open or delete meanwhile.
pub struct Held(File);

impl Held {
    pub fn open(path: &LocalPath) -> Result<Self> {
        let file = File::options()
            .access_mode(DELETE.0 | FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path.to_path_buf())?;
        Ok(Self(file))
    }

    pub fn found(&self) -> Result<Found> {
        let file: OwnedHandle = self.0.try_clone()?.into();
        let about = disk::about(&file)?;
        if about.attrs.is_link() || about.kind.is_container() {
            return Err(Error::unsupported());
        }
        Ok(Found {
            size: about.size,
            created: about.created,
            modified: about.modified,
            changed: disk::changed(&file)?,
        })
    }

    pub fn has_only_zeros(&mut self) -> Result<bool> {
        has_only_zeros(&mut self.0)
    }

    /// The name is gone when this returns, also on a server: nobody else has the file open, and it is closed here.
    pub fn delete(self, path: &LocalPath) -> Result<()> {
        file_ops::delete_open(&self.0.into(), path, true, true).map(|_| ())
    }
}

/// Makes a hidden file, and says whether it disappears when it is closed.
pub fn create_doomed(path: &LocalPath) -> Result<(File, bool)> {
    let file = File::options()
        .access_mode(GENERIC_WRITE.0 | DELETE.0)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0)
        .attributes(FILE_ATTRIBUTE_HIDDEN.0)
        .open(path.to_path_buf())?;
    let doomed = file_ops::doom(HANDLE(file.as_raw_handle())).is_ok();
    Ok((file, doomed))
}

pub fn spare(file: &File) -> Result<()> {
    file_ops::spare(HANDLE(file.as_raw_handle()))
}
