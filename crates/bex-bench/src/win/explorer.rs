//! What the kit asks File Explorer through its own scripting objects, before and after a measurement and never during
//! one: which view a folder has, how it is sorted, where its columns are. No accessibility interface is used.

use std::{
    path::Path,
    time::{Duration, Instant},
};
use windows::Win32::System::Variant::VARIANT;

use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
            IServiceProvider,
        },
        UI::Shell::{
            CM_COLUMNINFO, CM_ENUM_VISIBLE, CM_MASK_WIDTH, FVM_DETAILS, IColumnManager,
            IFolderView2, IShellBrowser, IShellWindows, IWebBrowserApp, SEE_MASK_FLAG_NO_UI,
            SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SID_STopLevelBrowser, SORT_ASCENDING, SORTCOLUMN,
            ShellExecuteExW, ShellWindows,
        },
        UI::WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::{GUID, HSTRING, Interface, PCWSTR, w},
};

use super::{
    desktop::{self, Window, scale},
    input,
    screen::Area,
};
use crate::{Fail, stop};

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

/// Asks Windows to open a folder in a new window, as a double click on a shortcut to it does. The window then lives where
/// a person's windows live. `explorer.exe /n,` is another way in: it starts a process of its own for every window, which
/// makes Explorer look slower than it is.
///
/// Returns at once: another thread does the asking, because Windows may keep it waiting until the window is there.
pub fn open_folder(folder: &Path) {
    desktop::leave_mark();
    let folder = HSTRING::from(folder);
    std::thread::spawn(move || {
        // SAFETY: COM on this thread for as long as it lives, and texts that outlive the call.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let mut what = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: w!("open"),
                lpFile: PCWSTR(folder.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // Whoever waits for the window notices when none comes.
            let _ = ShellExecuteExW(&mut what);
            CoUninitialize();
        }
    });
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
    /// The list of the active tab. A new window is not in Explorer's own list of windows at once.
    pub fn of(window: Window) -> Result<Self, Fail> {
        let start = Instant::now();
        loop {
            match Self::now(window) {
                Err(_) if start.elapsed() < Duration::from_secs(5) => {
                    stop::check()?;
                    input::pause(100);
                }
                found => return found,
            }
        }
    }

    fn now(window: Window) -> Result<Self, Fail> {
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
                if browser.HWND().is_ok_and(|handle| handle.0 == window.0) {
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
            if self.is_grouped()? {
                self.view
                    .SetGroupBy(&PROPERTYKEY::default(), true)
                    .map_err(failed)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    fn is_grouped(&self) -> Result<bool, Fail> {
        let mut key = PROPERTYKEY::default();
        // SAFETY: writes the key of the column it is grouped by, and an empty one for none.
        unsafe { self.view.GetGroupBy(&mut key, None) }.map_err(failed)?;
        Ok(key != PROPERTYKEY::default())
    }

    /// Whether it shows what every other program shows: Details view, sorted by name, not grouped. Asked after each run.
    pub fn is_details_by_name(&self) -> Result<(), Fail> {
        // SAFETY: a call on an interface that we hold.
        let mode = unsafe { self.view.GetCurrentViewMode() }.map_err(failed)?;
        let wrong = if mode != FVM_DETAILS.0 as u32 {
            "not in Details view"
        } else if self.sorted_by()? != (Some(Column::Name), true) {
            "not sorted by name"
        } else if self.is_grouped()? {
            "in groups"
        } else {
            return Ok(());
        };
        Err(Fail::new(format!(
            "File Explorer showed the test folder {wrong}, so this run can't be compared"
        )))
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
