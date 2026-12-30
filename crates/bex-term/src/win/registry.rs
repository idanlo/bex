//! Reading texts from the registry.

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, KEY_READ, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
            RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::wide;

/// A text value. An empty name is the key's default value.
pub fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    text_in(REG_ROUTINE_FLAGS(0), root, key, name)
}

/// The same in one of the two views of the registry: `RRF_SUBKEY_WOW6464KEY` or `RRF_SUBKEY_WOW6432KEY`.
pub fn text_in(view: REG_ROUTINE_FLAGS, root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let length = value(
        root,
        key,
        name,
        RRF_RT_REG_SZ | view,
        buffer.as_mut_ptr().cast(),
        size_of_val(&buffer),
    )?;
    let units = &buffer[..length / 2];
    let end = units.iter().position(|unit| *unit == 0);
    Some(String::from_utf16_lossy(
        &units[..end.unwrap_or(units.len())],
    ))
}

/// A number.
pub fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let mut out = 0u32;
    value(
        root,
        key,
        name,
        RRF_RT_REG_DWORD,
        (&raw mut out).cast(),
        size_of::<u32>(),
    )?;
    Some(out)
}

/// `out` has to have room for `size` bytes. Returns how many were written.
fn value(
    root: HKEY,
    key: &str,
    name: &str,
    kind: REG_ROUTINE_FLAGS,
    out: *mut core::ffi::c_void,
    size: usize,
) -> Option<usize> {
    let (key, name, mut size) = (wide(key), wide(name), size as u32);
    let (key, name) = (PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()));
    // SAFETY: both texts end with a zero, and the callers pass a buffer of theirs with its size.
    let result = unsafe { RegGetValueW(root, key, name, kind, None, Some(out), Some(&mut size)) };
    (result == ERROR_SUCCESS).then_some(size as usize)
}

/// The names of the keys in a key.
pub fn keys(root: HKEY, key: &str) -> Vec<String> {
    let (mut names, name, mut open) = (Vec::new(), wide(key), HKEY::default());
    // SAFETY: the text ends with a zero. The key is closed below, after the last use.
    let result = unsafe { RegOpenKeyExW(root, PCWSTR(name.as_ptr()), None, KEY_READ, &mut open) };
    if result != ERROR_SUCCESS {
        return names;
    }
    loop {
        let mut buffer = [0u16; 256]; // the longest name of a key, and the zero
        let mut length = buffer.len() as u32;
        let (at, out) = (names.len() as u32, Some(PWSTR(buffer.as_mut_ptr())));
        // SAFETY: the key is open, and the buffer is as long as is said.
        let result = unsafe { RegEnumKeyExW(open, at, out, &mut length, None, None, None, None) };
        if result != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
    }
    // SAFETY: opened above.
    let _ = unsafe { RegCloseKey(open) };
    names
}
