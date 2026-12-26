//! "Show in folder" of other programs, when Windows starts Bex for the folder (windows-shell.md, "Folders from other
//! programs").
//!
//! Windows says only the folder on the command line. The program that asked waits until some window says that it shows
//! that folder, and then tells that window which file to select. It waits for 20 seconds, and fails after that.

use std::path::{Path, PathBuf};

/// Says that this process shows the folder, until somebody has said which file to select there, or for three seconds. Gives
/// that file. Blocks, and longer when the folder is on a server that doesn't answer.
pub fn wait_for_selection(folder: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    return crate::win::show_in_folder::wait(folder)
        .inspect_err(|error| log::warn!("no selection for {}: {error}", folder.display()))
        .ok()
        .flatten();
    #[cfg(not(windows))]
    {
        let _ = folder;
        None
    }
}
