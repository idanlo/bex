//! The list of installed fonts.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey,
            RegEnumValueW, RegOpenKeyExW,
        },
    },
    core::{PWSTR, w},
};

/// Names as the Fonts folder shows them, `Segoe UI Bold (TrueType)`, with their files.
pub fn installed() -> Vec<(String, PathBuf)> {
    let windows = std::env::var_os("SystemRoot").map_or(PathBuf::from(r"C:\Windows"), Into::into);
    let mut all = Vec::new();
    // Fonts installed for this person only come second and with a full path.
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        read(root, &windows.join("Fonts"), &mut all);
    }
    all
}

fn read(root: HKEY, folder: &Path, all: &mut Vec<(String, PathBuf)>) {
    let mut key = HKEY::default();
    // SAFETY: a constant path, and a place for the key that lives until the call returns.
    let opened = unsafe {
        RegOpenKeyExW(
            root,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts"),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return;
    }
    let mut name = [0u16; 512];
    let mut data = [0u16; 1024];
    for index in 0.. {
        let mut name_len = name.len() as u32;
        let mut data_len = size_of_val(&data) as u32;
        let mut kind = 0;
        // SAFETY: both buffers are as large as we say and live until the call returns.
        let result = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr().cast()),
                Some(&mut data_len),
            )
        };
        if result != ERROR_SUCCESS {
            // The end, or a value too long to be a font: the ones before are enough.
            break;
        }
        if kind != REG_SZ.0 {
            continue;
        }
        let file = &data[..(data_len as usize / 2).min(data.len())];
        let file = String::from_utf16_lossy(file);
        let file = folder.join(file.trim_end_matches('\0'));
        let name = &name[..(name_len as usize).min(name.len())];
        all.push((String::from_utf16_lossy(name), file));
    }
    // SAFETY: opened above, and not used after this.
    let _ = unsafe { RegCloseKey(key) };
}
