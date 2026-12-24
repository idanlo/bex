//! ConPTY, and what else a terminal needs of Windows.

pub mod conpty;
pub mod drives;
pub mod environment;
pub mod keyboard;
pub mod programs;
pub mod registry;
pub mod shells;

use bex_core::error::Error;
use windows::Win32::{
    Foundation::WIN32_ERROR,
    System::{
        Memory::{HeapOptimizeResources, HeapSetInformation},
        SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        },
    },
};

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

/// Returns the memory of a closed terminal to Windows. The heap keeps small pieces for later otherwise, and there may be
/// no other terminal today.
pub fn give_memory_back() {
    let what = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    let size = size_of_val(&what);
    // SAFETY: the structure is of the size that is said. Without a heap this is about all of the process, and only
    // frees what they keep unused.
    let done = unsafe {
        HeapSetInformation(
            None,
            HeapOptimizeResources,
            Some((&raw const what).cast()),
            size,
        )
    };
    if let Err(e) = done {
        log::debug!("the heaps can't be made smaller: {e}");
    }
}
