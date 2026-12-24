//! Stand-ins for services that the standard library has nothing for. Only [`Services::fallback`] uses them.

use bex_core::{
    error::{Error, Result},
    job::JobCtl,
    path::LocalPath,
};

use crate::*;

/// Answers every call with `ErrorKind::Unsupported`.
pub struct Unsupported;

fn no<T>() -> Result<T> {
    Err(Error::unsupported())
}

impl DragDrop for Unsupported {
    fn accept_drops(&self, _: Owner, _: DropHandler) -> Result<Registration> {
        no()
    }
    fn start_drag(&self, _: Owner, _: Drag, _: DragDone) -> Result<()> {
        no()
    }
    fn drag(&self, _: Owner, _: &Drag) -> Result<DropEffects> {
        no()
    }
}

impl RecycleBin for Unsupported {
    fn can_recycle(&self, _: &LocalPath) -> Result<Recyclable> {
        no() // not `NoBin`, which would make the UI offer to delete for good
    }
    fn recycle(&self, _: &[LocalPath], _: &JobCtl) -> Result<Vec<Recycled>> {
        no()
    }
    fn restore(&self, _: &[Recycled]) -> Result<Vec<Result<()>>> {
        no()
    }
}

impl Watcher for Unsupported {
    fn watch(
        &self,
        _: &LocalPath,
        _: Box<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<Registration> {
        no()
    }
}
