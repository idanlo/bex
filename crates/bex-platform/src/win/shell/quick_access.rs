//! What is pinned in File Explorer's Quick access (windows-shell.md, section 11).

use bex_core::{error::Result, path::LocalPath};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::{Com::CoTaskMemFree, SystemServices::*},
        UI::Shell::*,
    },
    core::{GUID, Interface, w},
};

use super::super::error;
use crate::pins::{MOST_PINS, Tally};

/// `System.Home.IsPinned`. The folder also lists frequent folders and recent files.
const IS_PINNED: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x30c8eef4_a832_41e2_ab32_e3c3ca28fd29),
    pid: 4,
};

/// The pinned folders in Explorer's order, from what Explorer has written down: none of them is looked at. Blocks.
///
/// What has no path is left out, such as libraries and the Recycle Bin, and so are files and archives.
pub fn pinned() -> Result<(Vec<LocalPath>, Tally)> {
    let (mut found, mut tally) = (Vec::new(), Tally::default());
    // SAFETY: shell objects of this thread, which is an apartment. The text is read once and then freed.
    unsafe {
        let home: IShellItem =
            SHCreateItemFromParsingName(w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"), None)
                .map_err(error)?;
        let items: IEnumShellItems = home.BindToHandler(None, &BHID_EnumItems).map_err(error)?;
        while found.len() < MOST_PINS {
            let (mut next, mut count) = ([None], 0);
            if items.Next(&mut next, Some(&mut count)).is_err() || count == 0 {
                break;
            }
            let [Some(item)] = next else { break };
            tally.items += 1;
            let pinned = item
                .cast::<IShellItem2>()
                .and_then(|item| item.GetBool(&IS_PINNED));
            match pinned {
                Ok(pinned) if pinned.as_bool() => tally.pinned += 1,
                Ok(_) => continue,
                Err(_) => {
                    tally.silent += 1;
                    continue;
                }
            }
            // Answered from the item's name, which says what it was when it was pinned.
            let kinds = SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM;
            let is_folder = item
                .GetAttributes(kinds)
                .is_ok_and(|kind| kind == SFGAO_FILESYSTEM | SFGAO_FOLDER);
            if !is_folder {
                continue;
            }
            let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            found.extend(LocalPath::from_utf16(path.as_wide()));
            CoTaskMemFree(Some(path.0.cast()));
        }
    }
    tally.folders = found.len();
    Ok((found, tally))
}
