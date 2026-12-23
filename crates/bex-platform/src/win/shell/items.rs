//! Bex's paths as the shell's objects.

use bex_core::{
    error::{Error, ErrorKind, Result},
    location::Location,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::HWND,
        Storage::FileSystem::GetShortPathNameW,
        System::Com::CoTaskMemFree,
        UI::Shell::{Common::ITEMIDLIST, *},
    },
    core::{Interface, PCWSTR},
};

use super::super::{error, pcwstr};
use crate::Owner;

pub fn window(owner: Owner) -> HWND {
    HWND(owner.0 as *mut _)
}

pub fn window_or_none(owner: Owner) -> Option<HWND> {
    (owner != Owner::NONE).then(|| window(owner))
}

/// An error about one item.
pub fn about(path: &LocalPath) -> impl Fn(windows::core::Error) -> Error {
    let at = Location::Local(path.clone());
    move |e| error(e).at(&at)
}

/// The path as the shell and other programs can take it, with a zero at the end.
///
/// They don't know `\\?\`. For paths that need it there is often a second, short name, `C:\BEXTES~1\...`, which
/// Explorer uses in that case too.
pub fn shell_name(path: &LocalPath) -> Result<Vec<u16>> {
    if path.works_without_prefix() {
        return Ok(path.to_shell());
    }
    let long = path.to_win32();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: the name ends with a zero, and Windows is told the size of the buffer.
    let length = unsafe { GetShortPathNameW(pcwstr(&long), Some(&mut buffer)) } as usize;
    let short = buffer
        .get(..length)
        .filter(|_| length > 0)
        .and_then(LocalPath::from_utf16)
        .filter(LocalPath::works_without_prefix);
    short.map(|short| short.to_shell()).ok_or_else(|| {
        Error::new(ErrorKind::TooLong)
            .with_text("other programs can't open this path")
            .at(&Location::Local(path.clone()))
    })
}

/// The shell's name for an item, which it calls an item id list. Ours to free.
pub struct ItemId(*mut ITEMIDLIST);

impl Drop for ItemId {
    fn drop(&mut self) {
        // SAFETY: allocated by the shell for us. Null is fine.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

impl ItemId {
    pub fn of(path: &LocalPath) -> Result<Self> {
        let name = shell_name(path)?;
        let mut id = std::ptr::null_mut();
        // SAFETY: the name ends with a zero. Afterwards the id is ours.
        unsafe { SHParseDisplayName(pcwstr(&name), None, &mut id, 0, None) }
            .map_err(about(path))?;
        Ok(Self(id))
    }

    pub fn as_ptr(&self) -> *const ITEMIDLIST {
        self.0
    }
}

/// Items of one folder, as the shell wants them for menus and properties.
pub struct Group {
    pub folder: IShellFolder,
    items: Vec<ItemId>,
}

impl Group {
    pub fn of(paths: &[LocalPath]) -> Result<Self> {
        let first = paths
            .first()
            .ok_or_else(|| Error::other("no items were given"))?;
        match first.parent().filter(|_| !first.is_root()) {
            Some(parent) => Self::in_folder(&parent, paths),
            None => Self::of_roots(paths),
        }
    }

    fn in_folder(parent: &LocalPath, paths: &[LocalPath]) -> Result<Self> {
        let folder = folder(parent)?;
        let id = |path: &LocalPath| {
            if !path.parent().is_some_and(|p| p.is_same(parent)) {
                return Err(Error::other("the items are in different folders"));
            }
            let short = shell_name(path)?;
            let units = &short[..short.len() - 1];
            let start = units.iter().rposition(|&unit| unit == b'\\' as u16);
            let name = &short[start.map_or(0, |at| at + 1)..];
            let mut id = std::ptr::null_mut();
            // SAFETY: the name ends with a zero. Afterwards the id is ours.
            unsafe {
                folder.ParseDisplayName(
                    HWND::default(),
                    None,
                    PCWSTR(name.as_ptr()),
                    None,
                    &mut id,
                    std::ptr::null_mut(),
                )
            }
            .map_err(about(path))?;
            Ok(ItemId(id))
        };
        let items = paths.iter().map(id).collect::<Result<_>>()?;
        Ok(Self { folder, items })
    }

    /// Drives and shares, whose folder has no path.
    fn of_roots(paths: &[LocalPath]) -> Result<Self> {
        let mut folder = None;
        let mut items = Vec::new();
        for path in paths {
            let id = ItemId::of(path)?;
            let mut last = std::ptr::null_mut();
            // SAFETY: `last` points into `id`, and is copied before that is freed.
            let (parent, item): (IShellFolder, _) = unsafe {
                let parent = SHBindToParent(id.as_ptr(), Some(&mut last)).map_err(about(path))?;
                (parent, ItemId(ILClone(last)))
            };
            folder.get_or_insert(parent);
            items.push(item);
        }
        let folder = folder.ok_or_else(|| Error::other("no items were given"))?;
        Ok(Self { folder, items })
    }

    /// The items as one object: their menu, or what is dragged, copied and passed to programs.
    pub fn object<T: Interface>(&self, owner: HWND) -> Result<T> {
        let ids: Vec<_> = self.items.iter().map(ItemId::as_ptr).collect();
        // SAFETY: the ids belong to this folder and live as long as `self`.
        unsafe { self.folder.GetUIObjectOf(owner, &ids, None) }.map_err(error)
    }
}

/// A folder as the shell's object.
pub fn folder(path: &LocalPath) -> Result<IShellFolder> {
    let id = ItemId::of(path)?;
    // SAFETY: the id is valid during the call.
    unsafe { SHBindToObject(None, id.as_ptr(), None) }.map_err(about(path))
}
