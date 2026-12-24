//! ConPTY, and what else a terminal needs of Windows.

pub mod conpty;
pub mod environment;
pub mod programs;
pub mod registry;
pub mod shells;

use bex_core::error::Error;
use windows::Win32::Foundation::WIN32_ERROR;

/// Our error for one of the `windows` crate.
fn error(e: windows::core::Error) -> Error {
    match WIN32_ERROR::from_error(&e) {
        Some(code) => Error::from_windows(code.0),
        None => Error::other(e.message()).with_code(e.code().0 as u32),
    }
}

/// Text for a call that wants UTF-16 with a zero at the end.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
