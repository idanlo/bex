//! Which shells are installed.

use std::path::{Path, PathBuf};

use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
};

use super::{environment::Environment, registry};
use crate::shells::{Shell, ShellKind};

/// PowerShell 7 if there is one, Windows PowerShell, Command Prompt, Git Bash, then the Linux distributions.
pub fn installed() -> Vec<Shell> {
    let mut shells = Vec::new();
    let mut add = |id: &str, name: &str, kind, program: Option<PathBuf>| {
        if let Some(program) = program.and_then(|path| path.to_str().map(str::to_owned)) {
            shells.push(Shell::new(id, name, kind, program));
        }
    };
    let system = std::env::var_os("SystemRoot").map_or(PathBuf::from(r"C:\Windows"), PathBuf::from);
    let system = system.join("System32");
    let there = |path: PathBuf| is_there(&path).then_some(path);

    add("pwsh", "PowerShell", ShellKind::PowerShell, powershell_7());
    let powershell = there(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    add(
        "powershell",
        "Windows PowerShell",
        ShellKind::PowerShell,
        powershell,
    );
    add(
        "cmd",
        "Command Prompt",
        ShellKind::Cmd,
        there(system.join("cmd.exe")),
    );
    add("git-bash", "Git Bash", ShellKind::GitBash, git_bash());

    const LINUX: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let wsl = there(system.join("wsl.exe"));
    let mut distributions: Vec<String> = registry::keys(HKEY_CURRENT_USER, LINUX)
        .iter()
        .map(|key| format!(r"{LINUX}\{key}"))
        // 1: installed. Others are being installed or removed.
        .filter(|key| registry::number(HKEY_CURRENT_USER, key, "State") == Some(1))
        .filter_map(|key| registry::text(HKEY_CURRENT_USER, &key, "DistributionName"))
        // These belong to programs and have no shell for people.
        .filter(|name| !name.starts_with("docker-desktop") && !name.starts_with("rancher-desktop"))
        .collect();
    distributions.sort();
    for name in distributions {
        let kind = ShellKind::Wsl(name.clone());
        add(&format!("wsl:{name}"), &name, kind, wsl.clone());
    }
    shells
}

fn powershell_7() -> Option<PathBuf> {
    let on_path = std::env::var("PATH")
        .ok()
        .and_then(|path| on_path("pwsh.exe", &path));
    const REGISTERED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\pwsh.exe";
    let registered = || {
        [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
            .into_iter()
            .find_map(|root| registry::text(root, REGISTERED, ""))
            .map(PathBuf::from)
    };
    let usual = || {
        let programs = std::env::var_os("ProgramFiles")?;
        Some(Path::new(&programs).join(r"PowerShell\7\pwsh.exe"))
    };
    on_path
        .or_else(|| registered().filter(|path| is_there(path)))
        .or_else(|| usual().filter(|path| is_there(path)))
}

/// The `bash.exe` of Git for Windows, which its installer registers. Not any `bash.exe` on the PATH: the one in System32
/// starts Linux.
fn git_bash() -> Option<PathBuf> {
    let bash = |git: PathBuf| Some(git.join(r"bin\bash.exe")).filter(|path| is_there(path));
    let registered = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .flat_map(|root| {
            [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY]
                .map(|view| registry::text_in(view, root, r"SOFTWARE\GitForWindows", "InstallPath"))
        })
        .flatten()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let usual = [
        ("ProgramFiles", "Git"),
        ("ProgramFiles(x86)", "Git"),
        ("LocalAppData", r"Programs\Git"),
    ];
    let usual = usual.into_iter().filter_map(|(variable, folder)| {
        Some(PathBuf::from(std::env::var_os(variable)?).join(folder))
    });
    registered.chain(usual).find_map(bash).or_else(|| {
        let path = std::env::var("PATH").ok()?;
        folders_of(&path)
            .filter(|folder| is_there(&folder.join("git.exe")))
            // It is in `cmd`, `bin` or `mingw64\bin` of its folder. Cygwin has a git and a bash too, but no `cmd`.
            .flat_map(|folder| {
                folder
                    .ancestors()
                    .skip(1)
                    .take(2)
                    .map(PathBuf::from)
                    .collect::<Vec<_>>()
            })
            .filter(|git| is_there(&git.join(r"cmd\git.exe")))
            .find_map(bash)
    })
}

/// Without following links: programs from the Store are links that can be started but not opened.
fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| !found.is_dir())
}

fn on_path(name: &str, path: &str) -> Option<PathBuf> {
    folders_of(path)
        .map(|folder| folder.join(name))
        .find(|path| is_there(path))
}

/// The folders of a PATH.
fn folders_of(path: &str) -> impl Iterator<Item = &Path> {
    path.split(';')
        .map(|folder| folder.trim_matches('"'))
        // `.` on the PATH would run whatever is in the folder that somebody opens.
        .map(Path::new)
        .filter(|folder| folder.is_absolute())
}

/// The full path of a program. Windows' own search begins in Bex's folder and the current one, which is no place to
/// take a shell from.
pub fn find_program(name: &str, environment: &Environment) -> Option<String> {
    if Path::new(name).is_absolute() {
        return is_there(Path::new(name)).then(|| name.to_owned());
    }
    if name.contains(['\\', '/', ':']) {
        return None;
    }
    let path = environment.get("PATH")?;
    let with_ending = format!("{name}.exe");
    [name, &with_ending]
        .iter()
        .filter(|name| name.contains('.'))
        .find_map(|name| on_path(name, &path))
        .and_then(|path| path.to_str().map(str::to_owned))
}
