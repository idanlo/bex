//! What the kit asks File Explorer through its own scripting objects, before and after a measurement and never during
//! one: which view a folder has, how it is sorted, where its columns are. No accessibility interface is used.

use windows::Win32::System::Variant::VARIANT;
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::{CLSCTX_ALL, CoCreateInstance, IServiceProvider},
        UI::Shell::{
            CM_COLUMNINFO, CM_ENUM_VISIBLE, CM_MASK_WIDTH, FVM_DETAILS, IColumnManager,
            IFolderView2, IShellBrowser, IShellWindows, IWebBrowserApp, SID_STopLevelBrowser,
            SORT_ASCENDING, SORTCOLUMN, ShellWindows,
        },
    },
    core::{GUID, Interface},
};

use super::{
    desktop::{Window, scale},
    screen::Area,
};
use crate::Fail;

/// The columns that are clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Date,
    Size,
}

const STORAGE: GUID = GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac);

impl Column {
    fn key(self) -> PROPERTYKEY {
        let id = match self {
            Self::Name => 10,
            Self::Date => 14,
            Self::Size => 12,
        };
        PROPERTYKEY {
            fmtid: STORAGE,
            pid: id,
        }
    }
}

/// The list in one window of File Explorer.
pub struct List {
    view: IFolderView2,
    window: Window,
}

fn failed(e: windows::core::Error) -> Fail {
    Fail::new(format!(
        "Explorer did not answer about its window: {}",
        e.message()
    ))
}

impl List {
    /// The list of the active tab.
    pub fn of(window: Window) -> Result<Self, Fail> {
        // SAFETY: COM was started on this thread in `main`; the rest are calls on interfaces that we hold.
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).map_err(failed)?;
            for index in 0..windows.Count().map_err(failed)? {
                let Ok(item) = windows.Item(&VARIANT::from(index)) else {
                    continue;
                };
                let Ok(browser) = item.cast::<IWebBrowserApp>() else {
                    continue;
                };
                if browser
                    .HWND()
                    .is_ok_and(|handle| handle.0 as isize == window.0)
                {
                    let services: IServiceProvider = browser.cast().map_err(failed)?;
                    let shell: IShellBrowser = services
                        .QueryService(&SID_STopLevelBrowser)
                        .map_err(failed)?;
                    let view = shell.QueryActiveShellView().map_err(failed)?;
                    return Ok(Self {
                        view: view.cast().map_err(failed)?,
                        window,
                    });
                }
            }
        }
        Err(Fail::new("Explorer does not list its window"))
    }

    /// Details view, sorted by name, not grouped. Says whether it had to change something.
    pub fn details_by_name(&self) -> Result<bool, Fail> {
        let mut changed = false;
        // SAFETY: calls on an interface that we hold, with arguments that outlive them.
        unsafe {
            if self.view.GetCurrentViewMode().map_err(failed)? != FVM_DETAILS.0 as u32 {
                self.view
                    .SetCurrentViewMode(FVM_DETAILS.0 as u32)
                    .map_err(failed)?;
                changed = true;
            }
            if self.sorted_by()? != (Some(Column::Name), true) {
                let by_name = SORTCOLUMN {
                    propkey: Column::Name.key(),
                    direction: SORT_ASCENDING,
                };
                self.view.SetSortColumns(&[by_name]).map_err(failed)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// The column it is sorted by, if it is one of ours, and whether that is upwards.
    pub fn sorted_by(&self) -> Result<(Option<Column>, bool), Fail> {
        let mut columns = [SORTCOLUMN::default()];
        // SAFETY: as above.
        unsafe { self.view.GetSortColumns(&mut columns) }.map_err(failed)?;
        let [first] = columns;
        let same = |column: &Column| {
            column.key().pid == first.propkey.pid && first.propkey.fmtid == STORAGE
        };
        let column = [Column::Name, Column::Date, Column::Size]
            .into_iter()
            .find(same);
        Ok((column, first.direction == SORT_ASCENDING))
    }

    /// The rectangle of the list with its column headers.
    pub fn area(window: Window) -> Option<Area> {
        window.child("SHELLDLL_DefView").map(Window::area)
    }

    /// The middle of a column header on the screen.
    pub fn header(&self, column: Column) -> Result<(i32, i32), Fail> {
        let list =
            Self::area(self.window).ok_or_else(|| Fail::new("Explorer's list was not found"))?;
        let manager: IColumnManager = self.view.cast().map_err(failed)?;
        let scale = scale();
        // Room for the check boxes before the first column.
        let mut left = f64::from(list.x) + 22.0 * scale;
        // SAFETY: as above, with the number of columns that Explorer says.
        unsafe {
            let count = manager.GetColumnCount(CM_ENUM_VISIBLE).map_err(failed)?;
            let mut keys = vec![PROPERTYKEY::default(); count as usize];
            manager
                .GetColumns(CM_ENUM_VISIBLE, &mut keys)
                .map_err(failed)?;
            for key in keys {
                let mut info = CM_COLUMNINFO {
                    cbSize: size_of::<CM_COLUMNINFO>() as u32,
                    dwMask: CM_MASK_WIDTH.0 as u32,
                    ..Default::default()
                };
                manager.GetColumnInfo(&key, &mut info).map_err(failed)?;
                let width = f64::from(info.uWidth);
                if key == column.key() {
                    // Left of the middle: the small arrow for filters is at the right end.
                    let x = left + (width * 0.4).min(width - 30.0 * scale).max(8.0);
                    return Ok((x as i32, list.y + (13.0 * scale) as i32));
                }
                left += width;
            }
        }
        Err(Fail::new("Explorer does not show that column"))
    }
}
