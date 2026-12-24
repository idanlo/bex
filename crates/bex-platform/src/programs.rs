//! Programs that a person starts by their name, as in the Run box of Windows: `notepad`, `regedit`, `excel`,
//! `services.msc`.
//!
//! Only the folders of `PATH` and what is registered under "App Paths" are searched, never the current folder: a
//! download called `code.exe` must not run because somebody typed `code`.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use bex_core::{error::Result, path::LocalPath};

use crate::Owner;

/// The program with this name. `None` when there is none, and for a name with a folder in it.
///
/// Blocks, and for long when `PATH` has a folder on a server that is off. Those folders are asked last, so that they hold
/// up only names that nobody else knows.
pub fn find_program(name: &str) -> Option<PathBuf> {
    // Also what has another meaning for the registry.
    if name.is_empty() || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return None;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let endings = std::env::var("PATHEXT").ok();
    let names = file_names(name, endings.as_deref());
    let (far, near): (Vec<PathBuf>, Vec<PathBuf>) = std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .partition(|folder| is_far(folder));
    in_folders(&near, &names)
        .or_else(|| registered(name))
        .or_else(|| in_folders(&far, &names))
}

/// Starts a program, or opens a document such as `services.msc`. `arguments` go to it as they are.
///
/// Blocks until it runs, or until the person has answered what Windows asked: `ErrorKind::Cancelled` when they said no to
/// the administrator prompt.
pub fn start_program(
    owner: Owner,
    program: &Path,
    arguments: &str,
    folder: Option<&LocalPath>,
) -> Result<()> {
    #[cfg(windows)]
    return crate::win::programs::start(owner, program, arguments, folder);
    #[cfg(not(windows))]
    {
        let _ = owner;
        let mut command = std::process::Command::new(program);
        command.args(arguments.split_whitespace());
        if let Some(folder) = folder {
            command.current_dir(folder.to_path_buf());
        }
        Ok(command.spawn().map(drop)?)
    }
}

/// What the file of a program can be called: `code` is `code.exe` or `code.cmd`.
fn file_names(name: &str, endings: Option<&str>) -> Vec<String> {
    if cfg!(not(windows)) && endings.is_none() {
        return vec![name.into()];
    }
    let endings: Vec<&str> = endings
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .filter(|ending| ending.starts_with('.'))
        .collect();
    let lower = name.to_lowercase();
    if endings
        .iter()
        .any(|ending| lower.ends_with(&ending.to_lowercase()))
    {
        return vec![name.into()];
    }
    let with = |ending: &&str| format!("{name}{ending}");
    endings.iter().map(with).collect()
}

fn in_folders(folders: &[PathBuf], names: &[String]) -> Option<PathBuf> {
    folders
        .iter()
        .flat_map(|folder| names.iter().map(move |name| folder.join(OsStr::new(name))))
        // Programs from the Store are links that can't be followed, only started.
        .find(|file| file.symlink_metadata().is_ok_and(|about| !about.is_dir()))
}

/// Whether a folder is on another computer. Quick.
fn is_far(folder: &Path) -> bool {
    #[cfg(windows)]
    return LocalPath::from_path(folder).is_some_and(|path| {
        crate::win::places::drive_kind(&path.root()) == crate::DriveKind::Network
    });
    #[cfg(not(windows))]
    {
        let _ = folder;
        false
    }
}

/// What a program registered itself as: most are not in `PATH`.
fn registered(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    return crate::win::programs::registered(name);
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_needs_no_ending() {
        let endings = Some(".COM;.EXE;;rubbish;.MSC");
        assert_eq!(
            file_names("code", endings),
            ["code.COM", "code.EXE", "code.MSC"]
        );
        assert_eq!(file_names("services.msc", endings), ["services.msc"]);
        assert_eq!(
            file_names("my.tool", endings),
            ["my.tool.COM", "my.tool.EXE", "my.tool.MSC"]
        );
    }

    #[test]
    fn a_name_with_a_folder_is_no_program() {
        for name in ["", "/bin/ls", r"..\calc", r"C:\Windows\notepad.exe", "a?"] {
            assert_eq!(find_program(name), None, "{name}");
        }
        assert_eq!(find_program("no-such-program"), None);
    }

    #[test]
    fn folders_are_searched_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let folders = ["a", "b"].map(|name| folder.path().join(name));
        for folder in &folders {
            std::fs::create_dir(folder).unwrap();
        }
        std::fs::create_dir(folders[0].join("tool.exe")).unwrap();
        std::fs::write(folders[1].join("tool.exe"), "").unwrap();
        let names = ["tool.com".to_owned(), "tool.exe".to_owned()];
        assert_eq!(
            in_folders(&folders, &names),
            Some(folders[1].join("tool.exe")),
            "a folder is no program"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_has_its_programs() {
        for name in ["notepad", "regedit", "services.msc", "NOTEPAD.EXE"] {
            assert!(find_program(name).is_some(), "{name}");
        }
    }
}
