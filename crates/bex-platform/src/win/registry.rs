//! The person's part of the registry, for [`crate::win_e`].

use bex_core::error::{Error, Result};
use windows::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_UNSUPPORTED_TYPE,
            WIN32_ERROR,
        },
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_CREATE_SUB_KEY, KEY_READ,
            KEY_SET_VALUE, REG_CREATE_KEY_DISPOSITION, REG_CREATED_NEW_KEY, REG_DWORD,
            REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND,
            RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
            RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW,
            RegSetKeyValueW,
        },
    },
    core::PCWSTR,
};

use super::pcwstr;
use crate::win_e::{Registry, Text};

/// `HKEY_CURRENT_USER`.
pub struct CurrentUser;

impl Registry for CurrentUser {
    fn text(&self, key: &str, name: &str) -> Result<Option<Text>> {
        let (key, name) = (with_zero(key), with_zero(name));
        let mut buffer = vec![0u16; 1024];
        loop {
            let (mut kind, mut size) = (REG_VALUE_TYPE(0), (buffer.len() * 2) as u32);
            // SAFETY: the names end with a zero, and Windows is told the size of the buffer.
            let asked = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    pcwstr(&key),
                    pcwstr(&name),
                    // Somebody else's value goes back the way it was, with the names of variables in it.
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                    Some(&mut kind),
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            if asked == ERROR_MORE_DATA && size as usize > buffer.len() * 2 {
                buffer.resize(size as usize / 2 + 1, 0);
                continue;
            }
            return Ok(there(asked)?.map(|()| Text {
                text: super::text(&buffer),
                expands: kind == REG_EXPAND_SZ,
            }));
        }
    }

    fn number(&self, key: &str, name: &str) -> Result<Option<u32>> {
        number(HKEY_CURRENT_USER, key, name)
    }

    fn make_key(&self, key: &str) -> Result<bool> {
        let key = with_zero(key);
        let mut open = Open(HKEY::default());
        let mut what = REG_CREATE_KEY_DISPOSITION(0);
        // SAFETY: the name ends with a zero, and the results belong to this function.
        let made = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                pcwstr(&key),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_CREATE_SUB_KEY | KEY_SET_VALUE,
                None,
                &mut open.0,
                Some(&mut what),
            )
        };
        done(made)?;
        Ok(what == REG_CREATED_NEW_KEY)
    }

    fn set_text(&self, key: &str, name: &str, value: &Text) -> Result<()> {
        let kind = if value.expands { REG_EXPAND_SZ } else { REG_SZ };
        let text = with_zero(&value.text);
        let bytes: Vec<u8> = text.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        set(key, name, kind, &bytes)
    }

    fn set_number(&self, key: &str, name: &str, value: u32) -> Result<()> {
        set(key, name, REG_DWORD, &value.to_le_bytes())
    }

    fn remove_value(&self, key: &str, name: &str) -> Result<()> {
        let (key, name) = (with_zero(key), with_zero(name));
        // SAFETY: the names end with a zero.
        there(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, pcwstr(&key), pcwstr(&name)) })
            .map(drop)
    }

    fn remove_empty_key(&self, key: &str) -> Result<bool> {
        let key = with_zero(key);
        let mut open = Open(HKEY::default());
        // SAFETY: the name ends with a zero, and the result belongs to this function.
        let opened =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, pcwstr(&key), None, KEY_READ, &mut open.0) };
        if there(opened)?.is_none() {
            return Ok(true);
        }
        let (mut keys, mut values) = (0, 0);
        // SAFETY: the key is open, and the numbers belong to this function.
        done(unsafe {
            RegQueryInfoKeyW(
                open.0,
                None,
                None,
                None,
                Some(&mut keys),
                None,
                None,
                Some(&mut values),
                None,
                None,
                None,
                None,
            )
        })?;
        if keys + values > 0 {
            return Ok(false);
        }
        // SAFETY: the name ends with a zero. It refuses a key with others in it.
        done(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, pcwstr(&key)) })?;
        Ok(true)
    }
}

/// Whether a policy is on, for the person or for the PC.
pub fn policy(key: &str, name: &str) -> bool {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .any(|of| matches!(number(of, key, name), Ok(Some(value)) if value != 0))
}

fn number(of: HKEY, key: &str, name: &str) -> Result<Option<u32>> {
    let (key, name) = (with_zero(key), with_zero(name));
    let (mut number, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: the names end with a zero, and Windows is told the size of the number.
    let asked = unsafe {
        RegGetValueW(
            of,
            pcwstr(&key),
            pcwstr(&name),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut number).cast()),
            Some(&mut size),
        )
    };
    Ok(there(asked)?.map(|()| number))
}

/// Closes a key.
struct Open(HKEY);

impl Drop for Open {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: only this owns it.
            _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

fn set(key: &str, name: &str, kind: REG_VALUE_TYPE, bytes: &[u8]) -> Result<()> {
    let (key, name) = (with_zero(key), with_zero(name));
    // SAFETY: the names end with a zero, and Windows is told how many bytes there are.
    done(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            pcwstr(&key),
            pcwstr(&name),
            kind.0,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
        )
    })
}

fn done(result: WIN32_ERROR) -> Result<()> {
    if result.is_ok() {
        Ok(())
    } else {
        Err(Error::from_windows(result.0))
    }
}

/// `None` when it isn't there, or when it is something else than was asked for.
fn there(result: WIN32_ERROR) -> Result<Option<()>> {
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_UNSUPPORTED_TYPE => Ok(None),
        result => done(result).map(Some),
    }
}

fn with_zero(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = r"Software\BexTest\registry";

    #[test]
    fn values_come_back_as_they_were() {
        let registry = CurrentUser;
        assert!(registry.make_key(KEY).unwrap());
        assert!(!registry.make_key(KEY).unwrap());
        assert_eq!(registry.text(KEY, "").unwrap(), None);
        registry.remove_value(KEY, "").unwrap();
        let long = "שלום ".repeat(1000);
        for (text, expands) in [("", false), ("%TEMP%\\x", true), (long.as_str(), false)] {
            let value = Text {
                text: text.into(),
                expands,
            };
            registry.set_text(KEY, "", &value).unwrap();
            assert_eq!(registry.text(KEY, "").unwrap(), Some(value));
        }
        registry.set_number(KEY, "n", 4).unwrap();
        assert_eq!(registry.number(KEY, "n").unwrap(), Some(4));
        assert_eq!(registry.text(KEY, "n").unwrap(), None);
        assert!(!registry.remove_empty_key(KEY).unwrap());
        registry.remove_value(KEY, "").unwrap();
        registry.remove_value(KEY, "n").unwrap();
        assert!(registry.remove_empty_key(KEY).unwrap());
        assert!(registry.remove_empty_key(r"Software\BexTest").unwrap());
        assert_eq!(registry.text(KEY, "").unwrap(), None);
    }
}
