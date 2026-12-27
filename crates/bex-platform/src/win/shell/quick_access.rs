//! What is pinned in File Explorer's Quick access, and what was used last there (windows-shell.md, section 11).

use bex_core::{entry::Time, error::Result, path::LocalPath};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::{Com::CoTaskMemFree, SystemServices::*},
        UI::Shell::*,
    },
    core::{GUID, Interface, w},
};

use super::super::error;
use crate::pins::{MOST_PINS, OutsideRecents, Tally, by_place};

/// `System.Home.IsPinned`. The folder also lists frequent folders and recent files.
const IS_PINNED: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x30c8eef4_a832_41e2_ab32_e3c3ca28fd29),
    pid: 4,
};

/// `System.Home.SortOrder`: 0 for the first pin, 1 for the next. Explorer's own view of this folder sorts by it. What isn't
/// pinned has `u32::MAX`.
const PLACE: PROPERTYKEY = PROPERTYKEY {
    fmtid: IS_PINNED.fmtid,
    pid: 3,
};

/// `System.DateAccessed`. For a recent file it is when Explorer has seen it opened, and not what the disk says.
const LAST_USED: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
    pid: 16,
};

/// The pinned folders in Explorer's order, and what it lists beside them, from what Explorer has written down: nothing is
/// looked at. Blocks.
///
/// What has no path is left out, such as libraries and the Recycle Bin, and so are pinned files and archives.
pub fn read() -> Result<(Vec<LocalPath>, OutsideRecents, Tally)> {
    let (mut found, mut tally) = (Vec::new(), Tally::default());
    let mut recents = OutsideRecents::default();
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
            let about = item.cast::<IShellItem2>();
            let Ok(pinned) = (about.as_ref())
                .map_err(Clone::clone)
                .and_then(|about| about.GetBool(&IS_PINNED))
            else {
                tally.silent += 1;
                continue;
            };
            let pinned = pinned.as_bool();
            tally.pinned += usize::from(pinned);
            // Answered from the item's name, which says what it was when it was listed.
            let kinds = SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM;
            // It answers with more than it was asked for.
            let kind = item.GetAttributes(kinds).unwrap_or_default() & kinds;
            let is_folder = kind == SFGAO_FILESYSTEM | SFGAO_FOLDER;
            if !kind.contains(SFGAO_FILESYSTEM) || (pinned && !is_folder) {
                continue;
            }
            let Ok(text) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            let path = LocalPath::from_utf16(text.as_wide());
            CoTaskMemFree(Some(text.0.cast()));
            let Some(path) = path else { continue };
            if pinned {
                // It comes from the item's name too.
                let place = about.and_then(|about| about.GetUInt32(&PLACE)).ok();
                found.push((place.filter(|place| *place != u32::MAX), path));
            } else if is_folder {
                recents.folders.push(path);
            } else {
                let used = about.and_then(|about| about.GetFileTime(&LAST_USED));
                let used = used.map_or(Time::UNKNOWN, |time| {
                    let ticks =
                        (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
                    Time::from_filetime(ticks)
                });
                recents.files.push((path, used));
            }
        }
    }
    tally.folders = found.len();
    tally.placed = found.iter().filter(|(place, _)| place.is_some()).count();
    Ok((by_place(found), recents, tally))
}
