//! The services on Windows. See windows-shell.md for why each call is the one used.

mod bin_folder;
pub mod clipboard;
pub mod disk;
mod drag_data;
pub mod drag_drop;
mod drag_picture;
pub mod drag_window;
mod events;
pub mod file_operation;
pub mod file_ops;
pub mod format;
mod holders;
pub mod instance;
mod item_list;
pub mod legacy;
mod network;
mod ole;
pub mod places;
pub mod process;
pub mod programs;
pub mod registry;
pub mod rewrite;
pub mod secrets;
pub mod shell;
pub mod show_in_folder;
pub mod sort;
pub mod system;
pub mod unfinished;
pub mod watcher;

use bex_core::error::Error;
use windows::{Win32::Foundation::WIN32_ERROR, core::PCWSTR};

/// Our error for one of the `windows` crate.
fn error(e: windows::core::Error) -> Error {
    match WIN32_ERROR::from_error(&e) {
        Some(code) => Error::from_windows(code.0),
        None => Error::other(e.message()).with_code(e.code().0 as u32),
    }
}

/// A pointer to text that ends with a zero. The text has to outlive the call it is passed to.
fn pcwstr(text: &[u16]) -> PCWSTR {
    debug_assert_eq!(text.last(), Some(&0));
    PCWSTR(text.as_ptr())
}

/// The text in a buffer that Windows filled, up to the first zero.
fn text(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
