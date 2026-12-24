//! Windows Credential Manager (terminal-s3.md, B3).

use std::{ptr::null_mut, slice};

use bex_core::error::{Error, ErrorKind, Result};
use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
            CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
        },
    },
    core::{PWSTR, w},
};

use super::{error, pcwstr};
use crate::{Secret, Secrets};

const PREFIX: &str = "Bex/";

/// Generic credentials whose names start with `Bex/`.
pub struct WindowsSecrets;

fn target(key: &str) -> Vec<u16> {
    let name = PREFIX.encode_utf16().chain(key.encode_utf16());
    name.chain([0]).collect()
}

/// `None` where nothing is stored.
fn found<T>(result: windows::core::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
        Err(e) => Err(error(e)),
    }
}

impl Secrets for WindowsSecrets {
    fn get(&self, key: &str) -> Result<Option<Secret>> {
        let target = target(key);
        let mut credential: *mut CREDENTIALW = null_mut();
        // SAFETY: the name ends with a zero, and what Windows allocates is freed after it was read.
        unsafe {
            let read = CredReadW(pcwstr(&target), CRED_TYPE_GENERIC, None, &mut credential);
            if found(read)?.is_none() {
                return Ok(None);
            }
            let (at, length) = (
                (*credential).CredentialBlob,
                (*credential).CredentialBlobSize as usize,
            );
            let text = if length == 0 {
                Ok(String::new())
            } else {
                let bytes = slice::from_raw_parts_mut(at, length);
                let text = String::from_utf8(bytes.to_vec());
                bytes.fill(0); // no copies that nobody needs
                text
            };
            CredFree(credential.cast());
            let text = text.map_err(|_| Error::other("the stored secret is not text"))?;
            Ok(Some(Secret::new(text)))
        }
    }

    fn set(&self, key: &str, secret: &Secret) -> Result<()> {
        let bytes = secret.reveal().as_bytes();
        if bytes.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(ErrorKind::TooLong.into());
        }
        let mut target = target(key);
        let mut user: Vec<u16> = "Bex\0".encode_utf16().collect();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            UserName: PWSTR(user.as_mut_ptr()), // what the Credential Manager page shows
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_ptr().cast_mut(), // only read
            Persist: CRED_PERSIST_LOCAL_MACHINE,       // not on the person's other computers
            ..Default::default()
        };
        // SAFETY: everything the structure points at outlives the call.
        unsafe { CredWriteW(&credential, 0) }.map_err(error)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let target = target(key);
        // SAFETY: the name ends with a zero.
        let deleted = unsafe { CredDeleteW(pcwstr(&target), CRED_TYPE_GENERIC, None) };
        found(deleted).map(|_| ())
    }

    fn list(&self) -> Result<Vec<String>> {
        let (mut count, mut all) = (0, null_mut::<*mut CREDENTIALW>());
        // SAFETY: Windows allocates `count` pointers to credentials, all freed together after they were read.
        unsafe {
            if found(CredEnumerateW(w!("Bex/*"), None, &mut count, &mut all))?.is_none() {
                return Ok(Vec::new());
            }
            let names = slice::from_raw_parts(all, count as usize).iter();
            let names = names.filter_map(|&c| (*c).TargetName.to_string().ok());
            let mut keys: Vec<_> = names
                .filter_map(|name| Some(name.get(PREFIX.len()..)?.to_owned()))
                .collect();
            CredFree(all.cast());
            keys.sort();
            Ok(keys)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_and_removed() {
        let key = format!("test/{}", std::process::id());
        let all = WindowsSecrets;
        assert_eq!(all.get(&key).unwrap(), None);
        for text in ["wJalrXUtnFEMI/K7MDENG", "שלום", "", &"x".repeat(2560)] {
            all.set(&key, &Secret::new(text)).unwrap();
            assert_eq!(all.get(&key).unwrap(), Some(Secret::new(text)));
        }
        assert!(all.list().unwrap().contains(&key));
        let long = all.set(&key, &Secret::new("x".repeat(2561)));
        assert_eq!(long.unwrap_err().kind(), ErrorKind::TooLong);
        all.delete(&key).unwrap();
        all.delete(&key).unwrap();
        assert_eq!(all.get(&key).unwrap(), None);
        assert!(!all.list().unwrap().contains(&key));
    }
}
