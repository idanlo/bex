//! What a picture is opened among, so that the program can go on to the next one (windows-shell.md, "The files around it").
//!
//! Explorer's list is a "site" of the call that opens a file. When the program is a packaged app, such as Photos, Windows
//! asks that site which folder it shows and in which order, and hands the app a query for these files. So here is what a
//! list of Explorer would answer about ours. Windows reads the folder itself, and only when the app wants to know.

use bex_core::{
    dir::{Sort, SortBy},
    error::Result,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, E_POINTER, POINT, PROPERTYKEY},
        System::Com::{
            IPersist_Impl, IServiceProvider, IServiceProvider_Impl, StructuredStorage::PROPVARIANT,
        },
        UI::Shell::{
            Common::{ITEMIDLIST, PERCEIVED_TYPE_IMAGE},
            *,
        },
    },
    core::{BOOL, GUID, IUnknownImpl, Interface, PCSTR, PCWSTR, implement},
};

use super::{super::pcwstr, items::ItemId};

/// `SID_SFolderView`: what a site is asked for its list by.
const FOLDER_VIEW: GUID = GUID::from_u128(0xcde725b0_ccc9_4519_917e_325d72fab4ce);

/// A column of files, `System.ItemNameDisplay` and its neighbours.
const fn column(pid: u32) -> PROPERTYKEY {
    PROPERTYKEY {
        fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
        pid,
    }
}

const NAME: PROPERTYKEY = column(10);

/// Whether a program of this class, for a file of this type, wants to know the files around it: for pictures, and if it
/// is a packaged app. Others get a command line, and look into the folder themselves.
pub fn helps(extension: &[u16], class: &str) -> bool {
    let (mut kind, mut flags) = Default::default();
    // SAFETY: the extension ends with a zero.
    let asked = unsafe { AssocGetPerceivedType(pcwstr(extension), &mut kind, &mut flags, None) };
    class.starts_with("AppX") && asked.is_ok() && kind == PERCEIVED_TYPE_IMAGE
}

/// The site for a file of `folder`, which is shown in this order.
pub fn site(folder: &LocalPath, sort: Sort) -> Result<IServiceProvider> {
    let folder = ItemId::of(folder)?;
    Ok(View { folder, sort }.into())
}

/// The order as Windows knows it. Like ours, it goes by name where the first column says nothing. What only Bex can sort
/// by is given as the order of names.
fn columns(sort: Sort) -> Vec<SORTCOLUMN> {
    let direction = |descending| match descending {
        true => SORT_DESCENDING,
        false => SORT_ASCENDING,
    };
    let by = |propkey, descending| SORTCOLUMN {
        propkey,
        direction: direction(descending),
    };
    let first = match sort.by {
        SortBy::Name => return vec![by(NAME, sort.descending)],
        SortBy::Type => column(4),
        SortBy::Size => column(12),
        SortBy::Modified => column(14),
        SortBy::Created => column(15),
        SortBy::Arrival | SortBy::Folder | SortBy::StorageClass => return vec![by(NAME, false)],
    };
    vec![by(first, sort.descending), by(NAME, false)]
}

#[implement(
    IServiceProvider,
    IFolderView2,
    IColumnManager,
    IPersistIDList,
    Agile = false
)]
struct View {
    folder: ItemId,
    sort: Sort,
}

type Answer<T = ()> = windows::core::Result<T>;

/// What nobody asks when a file is opened, or what only a list on the screen can do.
fn no<T>() -> Answer<T> {
    Err(E_NOTIMPL.into())
}

#[allow(non_snake_case)]
impl IServiceProvider_Impl for View_Impl {
    fn QueryService(
        &self,
        service: *const GUID,
        iid: *const GUID,
        answer: *mut *mut core::ffi::c_void,
    ) -> Answer {
        if service.is_null() || iid.is_null() || answer.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked above, and what comes out is counted for the caller.
        unsafe {
            *answer = std::ptr::null_mut();
            if *service != FOLDER_VIEW {
                return no();
            }
            let view: IFolderView2 = self.to_interface();
            view.query(iid, answer).ok()
        }
    }
}

#[allow(non_snake_case)]
impl IPersist_Impl for View_Impl {
    fn GetClassID(&self) -> Answer<GUID> {
        no()
    }
}

#[allow(non_snake_case)]
impl IPersistIDList_Impl for View_Impl {
    fn SetIDList(&self, _: *const ITEMIDLIST) -> Answer {
        no()
    }

    fn GetIDList(&self) -> Answer<*mut ITEMIDLIST> {
        // SAFETY: a copy of a valid id, which the caller frees.
        let copy = unsafe { ILClone(self.folder.as_ptr()) };
        if copy.is_null() {
            return Err(windows::Win32::Foundation::E_OUTOFMEMORY.into());
        }
        Ok(copy)
    }
}

/// One column, the name: Windows doesn't open the file for a list without any.
#[allow(non_snake_case)]
impl IColumnManager_Impl for View_Impl {
    fn SetColumnInfo(&self, _: *const PROPERTYKEY, _: *const CM_COLUMNINFO) -> Answer {
        no()
    }

    fn GetColumnInfo(&self, _: *const PROPERTYKEY, _: *mut CM_COLUMNINFO) -> Answer {
        no()
    }

    fn GetColumnCount(&self, _: CM_ENUM_FLAGS) -> Answer<u32> {
        Ok(1)
    }

    fn GetColumns(&self, _: CM_ENUM_FLAGS, keys: *mut PROPERTYKEY, count: u32) -> Answer {
        if keys.is_null() || count < 1 {
            return Err(E_POINTER.into());
        }
        // SAFETY: there is room for `count`.
        unsafe { keys.write(NAME) };
        Ok(())
    }

    fn SetColumns(&self, _: *const PROPERTYKEY, _: u32) -> Answer {
        no()
    }
}

#[allow(non_snake_case)]
impl IFolderView2_Impl for View_Impl {
    /// Any item will do: a list without a selection isn't asked for its order.
    fn GetSelectedItem(&self, _: i32) -> Answer<i32> {
        Ok(0)
    }

    fn GetViewModeAndIconSize(&self, mode: *mut FOLDERVIEWMODE, size: *mut i32) -> Answer {
        // SAFETY: Windows gives places for the answers, or null for one it doesn't want.
        unsafe {
            if let Some(mode) = mode.as_mut() {
                *mode = FVM_DETAILS;
            }
            if let Some(size) = size.as_mut() {
                *size = 16;
            }
        }
        Ok(())
    }

    /// No groups.
    fn GetGroupBy(&self, key: *mut PROPERTYKEY, ascending: *mut BOOL) -> Answer {
        // SAFETY: as above. `ascending` is null in practice.
        unsafe {
            if let Some(key) = key.as_mut() {
                *key = PROPERTYKEY::default();
            }
            if let Some(ascending) = ascending.as_mut() {
                *ascending = true.into();
            }
        }
        Ok(())
    }

    fn GetSortColumnCount(&self) -> Answer<i32> {
        Ok(columns(self.sort).len() as i32)
    }

    fn GetSortColumns(&self, to: *mut SORTCOLUMN, count: i32) -> Answer {
        if to.is_null() {
            return Err(E_POINTER.into());
        }
        let columns = columns(self.sort);
        for (at, column) in columns.into_iter().enumerate().take(count.max(0) as usize) {
            // SAFETY: there is room for `count`.
            unsafe { to.add(at).write(column) };
        }
        Ok(())
    }

    fn GetCurrentFolderFlags(&self) -> Answer<u32> {
        Ok(0)
    }

    fn SetGroupBy(&self, _: *const PROPERTYKEY, _: BOOL) -> Answer {
        no()
    }
    fn SetViewProperty(
        &self,
        _: *const ITEMIDLIST,
        _: *const PROPERTYKEY,
        _: *const PROPVARIANT,
    ) -> Answer {
        no()
    }
    fn GetViewProperty(&self, _: *const ITEMIDLIST, _: *const PROPERTYKEY) -> Answer<PROPVARIANT> {
        no()
    }
    fn SetTileViewProperties(&self, _: *const ITEMIDLIST, _: &PCWSTR) -> Answer {
        no()
    }
    fn SetExtendedTileViewProperties(&self, _: *const ITEMIDLIST, _: &PCWSTR) -> Answer {
        no()
    }
    fn SetText(&self, _: FVTEXTTYPE, _: &PCWSTR) -> Answer {
        no()
    }
    fn SetCurrentFolderFlags(&self, _: u32, _: u32) -> Answer {
        no()
    }
    fn SetSortColumns(&self, _: *const SORTCOLUMN, _: i32) -> Answer {
        no()
    }
    fn GetItem(&self, _: i32, _: *const GUID, _: *mut *mut core::ffi::c_void) -> Answer {
        no()
    }
    fn GetVisibleItem(&self, _: i32, _: BOOL) -> Answer<i32> {
        no()
    }
    fn GetSelection(&self, _: BOOL) -> Answer<IShellItemArray> {
        no()
    }
    fn GetSelectionState(&self, _: *const ITEMIDLIST) -> Answer<u32> {
        no()
    }
    fn InvokeVerbOnSelection(&self, _: &PCSTR) -> Answer {
        no()
    }
    fn SetViewModeAndIconSize(&self, _: FOLDERVIEWMODE, _: i32) -> Answer {
        no()
    }
    fn SetGroupSubsetCount(&self, _: u32) -> Answer {
        no()
    }
    fn GetGroupSubsetCount(&self) -> Answer<u32> {
        no()
    }
    fn SetRedraw(&self, _: BOOL) -> Answer {
        no()
    }
    fn IsMoveInSameFolder(&self) -> Answer {
        no()
    }
    fn DoRename(&self) -> Answer {
        no()
    }
}

#[allow(non_snake_case)]
impl IFolderView_Impl for View_Impl {
    fn GetCurrentViewMode(&self) -> Answer<u32> {
        Ok(FVM_DETAILS.0 as u32)
    }
    fn SetCurrentViewMode(&self, _: u32) -> Answer {
        no()
    }
    fn GetFolder(&self, _: *const GUID, _: *mut *mut core::ffi::c_void) -> Answer {
        no()
    }
    fn Item(&self, _: i32) -> Answer<*mut ITEMIDLIST> {
        no()
    }
    fn ItemCount(&self, _: &_SVGIO) -> Answer<i32> {
        no()
    }
    fn Items(&self, _: &_SVGIO, _: *const GUID, _: *mut *mut core::ffi::c_void) -> Answer {
        no()
    }
    fn GetSelectionMarkedItem(&self) -> Answer<i32> {
        no()
    }
    fn GetFocusedItem(&self) -> Answer<i32> {
        no()
    }
    fn GetItemPosition(&self, _: *const ITEMIDLIST) -> Answer<POINT> {
        no()
    }
    fn GetSpacing(&self, _: *mut POINT) -> Answer {
        no()
    }
    fn GetDefaultSpacing(&self) -> Answer<POINT> {
        no()
    }
    fn GetAutoArrange(&self) -> Answer {
        no()
    }
    fn SelectItem(&self, _: i32, _: u32) -> Answer {
        no()
    }
    fn SelectAndPositionItems(
        &self,
        _: u32,
        _: *const *const ITEMIDLIST,
        _: *const POINT,
        _: u32,
    ) -> Answer {
        no()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks in the way that Windows does when it opens a picture (24H2).
    #[test]
    fn a_site_answers_what_windows_asks() {
        // SAFETY: a thread of the test's own, and places that are ours for every answer.
        unsafe {
            windows::Win32::System::Ole::OleInitialize(None).unwrap();
            let windows = LocalPath::parse(r"C:\Windows").unwrap();
            let site = site(&windows, Sort::new(SortBy::Modified)).unwrap();
            let other: Answer<IFolderView2> = site.QueryService(&GUID::from_u128(1));
            assert!(other.is_err());
            let view: IFolderView2 = site.QueryService(&FOLDER_VIEW).unwrap();
            assert!(view.GetSelectedItem(0).is_ok());
            let folder = view.cast::<IPersistIDList>().unwrap().GetIDList().unwrap();
            let mut name = [0; 260];
            assert!(SHGetPathFromIDListW(folder, &mut name).as_bool());
            ILFree(Some(folder));
            let end = name.iter().position(|&unit| unit == 0).unwrap();
            let name = LocalPath::from_utf16(&name[..end]).unwrap();
            assert!(name.is_same(&windows));
            let mut sorted = [SORTCOLUMN::default(); 2];
            assert_eq!(view.GetSortColumnCount().unwrap(), 2);
            view.GetSortColumns(&mut sorted).unwrap();
            assert_eq!(sorted[0].propkey.pid, 14);
            assert_eq!(sorted[0].direction, SORT_DESCENDING);
            assert_eq!(sorted[1].propkey, NAME);
            assert_eq!(sorted[1].direction, SORT_ASCENDING);
            let columns: IColumnManager = view.cast().unwrap();
            assert_eq!(columns.GetColumnCount(CM_ENUM_VISIBLE).unwrap(), 1);
        }
    }

    #[test]
    fn only_packaged_apps_for_pictures_are_told() {
        let dotted = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
        assert!(helps(
            &dotted(".jpg"),
            "AppX43hnxtbyyps62jhe9sqpdzxn1790zetc"
        ));
        assert!(!helps(&dotted(".jpg"), "IrfanView.jpg"));
        assert!(!helps(
            &dotted(".txt"),
            "AppX4ztfk9wxr86nxmzzq47px0nh0e58b8fw"
        ));
        assert!(!helps(&dotted("."), "AppX4ztfk9wxr86nxmzzq47px0nh0e58b8fw"));
    }
}
