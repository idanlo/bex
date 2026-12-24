//! Stand-ins for services that have no implementation yet.

use std::{ops::ControlFlow, sync::Arc};

use bex_core::{
    error::{Error, Result},
    job::JobCtl,
    path::LocalPath,
};

use crate::*;

/// Answers every call with `ErrorKind::Unsupported`, and yes-or-no questions with no.
///
/// Whoever builds a service removes its `impl` here once both `Services::new` and `Services::fallback` have a real one.
pub struct Unsupported;

fn no<T>() -> Result<T> {
    Err(Error::unsupported())
}

impl Icons for Unsupported {
    fn icon(&self, _: IconOf, _: u32, reply: Reply<Arc<Image>>) {
        reply(no());
    }
    fn clear(&self) {}
}

impl Thumbnails for Unsupported {
    fn thumbnail(&self, _: ThumbnailRequest, reply: Reply<Image>) {
        reply(no());
    }
}

impl Shell for Unsupported {
    fn type_names(&self, _: Vec<Arc<str>>, reply: Reply<Vec<(Arc<str>, Arc<str>)>>) {
        reply(no());
    }
    fn apps_for(&self, _: Arc<str>, reply: Reply<Vec<App>>) {
        reply(no());
    }
    fn open(&self, _: Owner, _: LocalPath, _: OpenAs, reply: Reply<()>) {
        reply(no());
    }
    fn shortcut_target(&self, _: LocalPath, reply: Reply<LocalPath>) {
        reply(no());
    }
    fn properties(&self, _: Owner, _: Vec<LocalPath>, reply: Reply<()>) {
        reply(no());
    }
    fn reveal_in_explorer(&self, _: LocalPath, reply: Reply<()>) {
        reply(no());
    }
    fn who_uses(&self, _: Vec<LocalPath>, reply: Reply<Vec<String>>) {
        reply(no());
    }
    fn prepare_menu(&self, _: MenuTarget) {}
    fn show_menu(&self, _: MenuTarget, _: i32, _: i32, _: bool, reply: Reply<MenuChoice>) {
        reply(no());
    }
    fn on_types_changed(&self, _: Changed) -> Result<Registration> {
        no()
    }
}

impl Clipboard for Unsupported {
    fn has_files(&self) -> bool {
        false
    }
    fn set_files(&self, _: Owner, _: &FilesOnClipboard) -> Result<()> {
        no()
    }
    fn files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        reply(no());
    }
    fn files_were_moved(&self, reply: Reply<()>) {
        reply(no());
    }
    fn on_change(&self, _: Changed) -> Result<Registration> {
        no()
    }
}

impl DragDrop for Unsupported {
    fn accept_drops(&self, _: Owner, _: DropHandler) -> Result<Registration> {
        no()
    }
    fn drag(
        &self,
        _: Owner,
        _: &[LocalPath],
        _: DropEffects,
        _: Option<&DragImage>,
    ) -> Result<DropEffects> {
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

impl FastOps for Unsupported {
    fn rename(&self, _: &LocalPath, _: &LocalPath, _: bool) -> Result<()> {
        no()
    }
    fn copy(
        &self,
        _: &LocalPath,
        _: &LocalPath,
        _: bool,
        _: &JobCtl,
        _: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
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

impl Secrets for Unsupported {
    fn get(&self, _: &str) -> Result<Option<Secret>> {
        no()
    }
    fn set(&self, _: &str, _: &Secret) -> Result<()> {
        no()
    }
    fn delete(&self, _: &str) -> Result<()> {
        no()
    }
}
