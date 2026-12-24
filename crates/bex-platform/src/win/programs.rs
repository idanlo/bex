//! Starting programs by their name (windows-shell.md, section 5).

use std::{
    os::windows::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

use bex_core::{
    error::{Error, Result},
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_BAD_EXE_FORMAT, ERROR_EXE_MACHINE_TYPE_MISMATCH, ERROR_INVALID_EXE_SIGNATURE,
            ERROR_SUCCESS, HWND, WIN32_ERROR,
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            Registry::{
                HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
                RegGetValueW,
            },
        },
        UI::{
            Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::PCWSTR,
};

use super::{error, pcwstr, text};
use crate::Owner;

/// The program under "App Paths". The person's own ones come first.
pub fn registered(name: &str) -> Option<PathBuf> {
    let file = if name.contains('.') {
        name.to_owned()
    } else {
        format!("{name}.exe")
    };
    let key = with_zero(&format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{file}"
    ));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|root| {
            let mut buffer = [0u16; 1024];
            let mut size = size_of_val(&buffer) as u32;
            // SAFETY: the name of the key ends with a zero, and Windows is told the size of the buffer. Without a name
            // it is the default value.
            let asked = unsafe {
                RegGetValueW(
                    root,
                    pcwstr(&key),
                    PCWSTR::null(),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                    None,
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            // Some installers put quotes around it.
            let program = PathBuf::from(text(&buffer).trim().trim_matches('"'));
            (asked == ERROR_SUCCESS && program.is_absolute()).then_some(program)
        })
}

pub fn start(
    owner: Owner,
    program: &Path,
    arguments: &str,
    folder: Option<&LocalPath>,
) -> Result<()> {
    let _apartment = Apartment::enter();
    let file: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    let arguments = with_zero(arguments);
    // Programs can't start in a folder that they couldn't open. They get along without.
    let folder = folder.filter(|folder| folder.works_without_prefix());
    let folder = folder.map(LocalPath::to_shell);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: this thread ends right after, and we want to know whether it worked. NO_UI: the message is ours.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        // The administrator prompt belongs to a window. Without one it may wait in the taskbar.
        hwnd: HWND(owner.0 as *mut _),
        lpFile: pcwstr(&file),
        lpParameters: pcwstr(&arguments),
        lpDirectory: folder.as_deref().map_or(PCWSTR::null(), pcwstr),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: all texts end with a zero and outlive the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(why_not)
}

/// Why something did not start. For a file that is no program, or one for another processor, Windows' sentence has a
/// `%1` in it and speaks of versions.
pub fn why_not(e: windows::core::Error) -> Error {
    const NO_PROGRAM: [WIN32_ERROR; 3] = [
        ERROR_BAD_EXE_FORMAT,
        ERROR_EXE_MACHINE_TYPE_MISMATCH,
        ERROR_INVALID_EXE_SIGNATURE,
    ];
    if NO_PROGRAM.iter().any(|code| code.to_hresult() == e.code()) {
        log::info!("not a program for this PC: {:#010x}", e.code().0);
        return Error::other("It isn't a program for this PC.");
    }
    error(e)
}

/// COM on this thread, which extensions of the shell expect.
struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        // SAFETY: left again by the same thread when this is dropped.
        let entered =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if let Err(e) = entered.ok() {
            log::warn!(
                "programs are started without COM: {}",
                Error::other(e.message())
            );
        }
        Self(entered.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: once for the successful call above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn with_zero(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use bex_core::error::ErrorKind;

    use super::*;

    #[test]
    fn what_does_not_start_is_said() {
        let missing = Path::new(r"C:\Windows\no-such-program.exe");
        let error = start(Owner::NONE, missing, "", None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn what_is_no_program_is_said_in_words() {
        let folder = tempfile::tempdir().unwrap();
        let broken = folder.path().join("broken.exe");
        std::fs::write(&broken, "just text").unwrap();
        let error = start(Owner::NONE, &broken, "", None).unwrap_err();
        let said = (error.text(), error.code());
        assert_eq!(said, (Some("It isn't a program for this PC."), None));
    }

    #[test]
    fn unknown_names_are_not_registered() {
        assert_eq!(registered("no-such-program"), None);
    }
}
