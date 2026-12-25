//! What Win+E opens for this person (windows-shell.md, "Win+E").
//!
//! Windows looks the key up in the registry each time it is pressed: `shell\opennewwindow\command` of a class of its
//! own. A value of the person's own goes before that of Windows, needs no administrator, and holds at once.
//!
//! The registry is the only place where Bex keeps this. What was there before is kept in the same key, in values whose
//! names begin with `Bex.`. So one `reg delete` of the class puts Windows back, whatever became of Bex.

use std::{
    io::ErrorKind::NotFound,
    path::{Path, PathBuf},
};

use bex_core::{
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};

use crate::DriveKind;

/// From the first that may have to be made down to the one with the command.
const KEYS: [&str; 5] = [
    r"Software\Classes\CLSID",
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}",
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell",
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow",
    COMMAND,
];
const COMMAND: &str =
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command";
/// The command line is the value without a name. Windows takes it only when this one is there and empty: its own has the
/// class that opens File Explorer in it.
const DELEGATE: &str = "DelegateExecute";
/// The program that Bex put there.
const EXE: &str = "Bex.Exe";
/// How many of [`KEYS`] Bex made, counted from the last.
const MADE: &str = "Bex.KeysMade";
const BEFORE: &str = "Bex.Before";
const BEFORE_DELEGATE: &str = "Bex.BeforeDelegateExecute";

/// What Win+E opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opens {
    /// File Explorer, as Windows comes.
    FileExplorer,
    /// The program that asks.
    ThisBex,
    /// Another copy of Bex.
    OtherBex(PathBuf),
    /// Another program, by the name of its file.
    Other(String),
}

/// Finds out what Win+E opens. Blocks, for microseconds.
pub fn opens() -> Result<Opens> {
    Key(registry()).opens(&this_exe()?)
}

/// Lets Win+E open this `bex.exe`. What was there is kept for [`turn_off`]. Blocks, for microseconds.
pub fn turn_on() -> Result<()> {
    Key(registry()).turn_on(&this_exe()?)
}

/// Takes out what [`turn_on`] put in, and puts back what was there before. Nothing happens when Win+E doesn't open this
/// `bex.exe`. Blocks, for microseconds.
pub fn turn_off() -> Result<()> {
    Key(registry()).turn_off(&this_exe()?)
}

/// Call it at every start: when Win+E opens a `bex.exe` that is gone, this one is taken for the same, moved or renamed,
/// and gets the key. A copy that still exists keeps it, and so does one on a disk or a server that doesn't answer.
///
/// Blocks, and for long when that server is off. Says whether the key was changed.
pub fn follow_move() -> Result<bool> {
    Key(registry()).follow_move(&this_exe()?, is_gone)
}

/// Whether this `bex.exe` is somewhere from where Win+E can always start it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExePlace {
    /// It is.
    Good,
    /// In a folder that Windows may empty. A zip that is opened in File Explorer or 7-Zip starts it from there.
    Temporary,
    /// On a share, by its path or by a letter: `\\files01\tools`, `tools (\\files01) (T:)`.
    Network(String),
    /// On a stick, a memory card or a disc: `USB Drive (E:)`.
    Removable(String),
    /// Windows starts nothing with a path this long by a key.
    TooLong,
}

/// Finds that out. Touches no file and asks no server. Blocks, for microseconds; on a removable drive it reads the name of
/// the drive.
pub fn place() -> Result<ExePlace> {
    let exe = this_exe()?;
    Ok(match LocalPath::from_path(&exe) {
        Some(exe) => place_of(&exe, &temporary_folders(), kind_and_name),
        None => ExePlace::Good,
    })
}

/// Where this `bex.exe` is.
pub fn this_exe() -> Result<PathBuf> {
    Ok(std::env::current_exe()?)
}

/// Whether it is in the person's Downloads, where people tidy up. Blocks: the first question loads a part of the shell.
pub fn is_in_downloads() -> bool {
    #[cfg(windows)]
    let places = crate::win::places::WindowsPlaces;
    #[cfg(not(windows))]
    let places = crate::fallback::StdPlaces;
    let downloads = crate::Places::known_folder(&places, crate::KnownFolder::Downloads);
    let exe = this_exe().ok().and_then(|exe| LocalPath::from_path(&exe));
    matches!((exe, downloads), (Some(exe), Some(downloads)) if exe.is_inside(&downloads))
}

/// Whether the policy "Turn off Windows Key hotkeys" is on, for the person or for the PC. Win+E does nothing there. Blocks,
/// for microseconds.
pub fn keys_are_off() -> bool {
    #[cfg(windows)]
    return crate::win::registry::policy(
        r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
        "NoWinKeys",
    );
    #[cfg(not(windows))]
    false
}

/// The folders for things that need not stay. Each variable can be missing, and `%TEMP%` can be the short form of a name.
fn temporary_folders() -> Vec<LocalPath> {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let below = |name: &str, folder: &str| variable(name).map(|path| path.join(folder));
    [
        variable("TEMP"),
        variable("TMP"),
        below("LOCALAPPDATA", "Temp"),
        below("SystemRoot", "Temp"),
        below("SystemRoot", "SystemTemp"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path| LocalPath::from_path(&path))
    // `TEMP=C:\` would make everything temporary.
    .filter(|path| !path.is_root())
    .collect()
}

#[cfg(windows)]
fn kind_and_name(root: &LocalPath) -> (DriveKind, String) {
    use crate::{Places as _, win::places};
    let kind = places::drive_kind(root);
    if root.is_unc() {
        return (kind, root.to_string());
    }
    let info = matches!(kind, DriveKind::Removable | DriveKind::Optical)
        .then(|| places::WindowsPlaces.volume_info(root).ok())
        .flatten();
    (
        kind,
        places::drive(root.clone(), true).display_name(info.as_ref()),
    )
}

#[cfg(not(windows))]
fn kind_and_name(root: &LocalPath) -> (DriveKind, String) {
    (DriveKind::Fixed, root.to_string())
}

/// The first that applies: a temporary folder on a stick is most of all temporary.
fn place_of(
    exe: &LocalPath,
    temporary: &[LocalPath],
    kind_and_name: impl Fn(&LocalPath) -> (DriveKind, String),
) -> ExePlace {
    if temporary.iter().any(|folder| exe.is_inside(folder)) {
        return ExePlace::Temporary;
    }
    match kind_and_name(&exe.root()) {
        (DriveKind::Network, name) => ExePlace::Network(name),
        (DriveKind::Removable | DriveKind::Optical, name) => ExePlace::Removable(name),
        _ if exe.utf16_len() > LONGEST => ExePlace::TooLong,
        _ => ExePlace::Good,
    }
}

/// Whether the file is certainly not there any more.
fn is_gone(file: &Path) -> bool {
    let missing = |path: &Path| matches!(path.symlink_metadata(), Err(e) if e.kind() == NotFound);
    let root = file.ancestors().last().unwrap_or(file);
    missing(file) && root.metadata().is_ok()
}

/// A text in the registry, with its kind: other programs use the one in which names of variables are replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Text {
    pub text: String,
    pub expands: bool,
}

impl Text {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            expands: false,
        }
    }
}

/// The person's part of the registry, `HKEY_CURRENT_USER`. The value without a name is `""`.
pub(crate) trait Registry {
    /// `None` when there is no such key or value, or when it is no text.
    fn text(&self, key: &str, name: &str) -> Result<Option<Text>>;
    fn number(&self, key: &str, name: &str) -> Result<Option<u32>>;
    /// Says whether it had to be made.
    fn make_key(&self, key: &str) -> Result<bool>;
    fn set_text(&self, key: &str, name: &str, value: &Text) -> Result<()>;
    fn set_number(&self, key: &str, name: &str, value: u32) -> Result<()>;
    /// Does nothing when it isn't there.
    fn remove_value(&self, key: &str, name: &str) -> Result<()>;
    /// Leaves a key that has something in it, and says whether it is gone.
    fn remove_empty_key(&self, key: &str) -> Result<bool>;
}

#[cfg(windows)]
fn registry() -> impl Registry {
    crate::win::registry::CurrentUser
}

/// For looking at the settings page on a Mac: it lasts as long as the process.
#[cfg(not(windows))]
fn registry() -> impl Registry {
    static MEMORY: memory::Memory = memory::Memory::new();
    &MEMORY
}

struct Key<R>(R);

impl<R: Registry> Key<R> {
    /// The program that Bex put there, unless somebody else wrote over it since.
    fn bex(&self) -> Result<Option<PathBuf>> {
        let command = self.0.text(COMMAND, "")?.map(|value| value.text);
        let delegate = self.0.text(COMMAND, DELEGATE)?.map(|value| value.text);
        let exe = self
            .0
            .text(COMMAND, EXE)?
            .map(|exe| PathBuf::from(exe.text));
        Ok(exe.filter(|exe| delegate.as_deref() == Some("") && command == command_line(exe).ok()))
    }

    fn opens(&self, this: &Path) -> Result<Opens> {
        if let Some(exe) = self.bex()? {
            return Ok(if is_same(&exe, this) {
                Opens::ThisBex
            } else {
                Opens::OtherBex(exe)
            });
        }
        // Without this value the one of Windows counts, and that is File Explorer whatever the command says.
        if self.0.text(COMMAND, DELEGATE)?.is_none() {
            return Ok(Opens::FileExplorer);
        }
        let command = self.0.text(COMMAND, "")?.unwrap_or_else(|| Text::plain(""));
        let program = program(&command.text);
        // Somebody wrote it by hand, or a script of the company did.
        if is_same(Path::new(program), this) {
            return Ok(Opens::ThisBex);
        }
        Ok(Opens::Other(file_name(program).into()))
    }

    fn turn_on(&self, this: &Path) -> Result<()> {
        let command = command_line(this)?;
        let was_bex = self.bex()?.is_some();
        // Only the first keys can be missing, never one between two others.
        let mut made = 0;
        for key in KEYS {
            made += u32::from(self.0.make_key(key)?);
        }
        if self.0.number(COMMAND, MADE)?.is_none() {
            self.0.set_number(COMMAND, MADE, made)?;
        }
        // From one Bex to the next, what was there before is what was there before the first.
        if !was_bex {
            for (from, to) in [("", BEFORE), (DELEGATE, BEFORE_DELEGATE)] {
                match self.0.text(COMMAND, from)? {
                    Some(value) => self.0.set_text(COMMAND, to, &value)?,
                    None => self.0.remove_value(COMMAND, to)?,
                }
            }
        }
        let exe = Text::plain(this.to_string_lossy());
        self.0.set_text(COMMAND, EXE, &exe)?;
        self.0.set_text(COMMAND, "", &Text::plain(command))?;
        // Last: from here on it counts.
        self.0.set_text(COMMAND, DELEGATE, &Text::plain(""))
    }

    fn turn_off(&self, this: &Path) -> Result<()> {
        if self.opens(this)? != Opens::ThisBex {
            return Ok(());
        }
        for (to, from) in [(DELEGATE, BEFORE_DELEGATE), ("", BEFORE)] {
            match self.0.text(COMMAND, from)? {
                Some(value) => self.0.set_text(COMMAND, to, &value)?,
                None => self.0.remove_value(COMMAND, to)?,
            }
        }
        let made = self.0.number(COMMAND, MADE)?.unwrap_or(0) as usize;
        for name in [BEFORE, BEFORE_DELEGATE, EXE, MADE] {
            self.0.remove_value(COMMAND, name)?;
        }
        for key in KEYS.iter().rev().take(made) {
            if !self.0.remove_empty_key(key)? {
                break;
            }
        }
        Ok(())
    }

    fn follow_move(&self, this: &Path, is_gone: impl Fn(&Path) -> bool) -> Result<bool> {
        match self.bex()? {
            Some(exe) if !is_same(&exe, this) && is_gone(&exe) => {
                self.turn_on(this)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

fn is_same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Win+E starts no program with a longer path, with or without `\\\\?\\`: "Application not found".
const LONGEST: usize = 259;

/// The command line that starts this program.
///
/// Windows replaces `%1`, `%L` and the like in it, but only in what the program is told about itself. Which program it
/// starts, it reads before that. So a folder called `100%Lab` needs nothing, and a doubled `%%` would even be wrong.
fn command_line(exe: &Path) -> Result<String> {
    let exe = exe.to_string_lossy();
    if exe.encode_utf16().count() > LONGEST {
        return Err(Error::new(ErrorKind::TooLong));
    }
    Ok(format!("\"{exe}\""))
}

fn file_name(program: &str) -> &str {
    program.rsplit(['\\', '/']).next().unwrap_or(program)
}

/// The program that a command line starts.
fn program(command: &str) -> &str {
    let command = command.trim();
    match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => {
            // Without quotes a space may be part of the path, or end it.
            let end = command.to_lowercase().find(".exe").map(|at| at + 4);
            let end = end.or_else(|| command.find(' '));
            end.and_then(|end| command.get(..end)).unwrap_or(command)
        }
    }
}

/// A registry in memory, for tests and where there is none.
#[cfg(any(not(windows), test))]
mod memory {
    use std::collections::BTreeMap;

    use parking_lot::Mutex;

    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Value {
        Text(Text),
        Number(u32),
    }

    type Values = BTreeMap<String, Value>;

    #[derive(Debug, Default)]
    pub struct Memory(Mutex<BTreeMap<String, Values>>);

    impl Memory {
        pub const fn new() -> Self {
            Self(Mutex::new(BTreeMap::new()))
        }

        fn get(&self, key: &str, name: &str) -> Option<Value> {
            self.0.lock().get(key)?.get(name).cloned()
        }

        fn set(&self, key: &str, name: &str, value: Value) {
            let mut keys = self.0.lock();
            keys.entry(key.into())
                .or_default()
                .insert(name.into(), value);
        }

        #[cfg(test)]
        pub fn dump(&self) -> String {
            format!("{:?}", self.0.lock())
        }
    }

    impl Registry for &Memory {
        fn text(&self, key: &str, name: &str) -> Result<Option<Text>> {
            Ok(match self.get(key, name) {
                Some(Value::Text(text)) => Some(text),
                _ => None,
            })
        }

        fn number(&self, key: &str, name: &str) -> Result<Option<u32>> {
            Ok(match self.get(key, name) {
                Some(Value::Number(number)) => Some(number),
                _ => None,
            })
        }

        fn make_key(&self, key: &str) -> Result<bool> {
            let mut keys = self.0.lock();
            let is_new = !keys.contains_key(key);
            keys.entry(key.into()).or_default();
            Ok(is_new)
        }

        fn set_text(&self, key: &str, name: &str, value: &Text) -> Result<()> {
            self.set(key, name, Value::Text(value.clone()));
            Ok(())
        }

        fn set_number(&self, key: &str, name: &str, value: u32) -> Result<()> {
            self.set(key, name, Value::Number(value));
            Ok(())
        }

        fn remove_value(&self, key: &str, name: &str) -> Result<()> {
            if let Some(values) = self.0.lock().get_mut(key) {
                values.remove(name);
            }
            Ok(())
        }

        fn remove_empty_key(&self, key: &str) -> Result<bool> {
            let mut keys = self.0.lock();
            let below = format!("{key}\\");
            let is_empty = keys.get(key).is_none_or(BTreeMap::is_empty)
                && !keys.keys().any(|other| other.starts_with(&below));
            if is_empty {
                keys.remove(key);
            }
            Ok(is_empty)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{memory::Memory, *};

    const A: &str = r"C:\Tools\Bex\bex.exe";
    const B: &str = r"D:\שולחן\bex.exe";

    fn opens(registry: &Memory, this: &str) -> Opens {
        Key(registry).opens(Path::new(this)).unwrap()
    }

    fn on(registry: &Memory, this: &str) {
        Key(registry).turn_on(Path::new(this)).unwrap();
        assert_eq!(opens(registry, this), Opens::ThisBex);
    }

    fn off(registry: &Memory, this: &str) {
        Key(registry).turn_off(Path::new(this)).unwrap();
    }

    fn set(registry: &Memory, name: &str, text: &str, expands: bool) {
        let text = Text {
            text: text.into(),
            expands,
        };
        registry.set_text(COMMAND, name, &text).unwrap();
    }

    /// What the Files app leaves there.
    fn other_program(registry: &Memory) {
        for key in KEYS {
            registry.make_key(key).unwrap();
        }
        set(
            registry,
            "",
            r#""%LOCALAPPDATA%\Files\Files.App.Launcher.exe""#,
            true,
        );
        set(registry, DELEGATE, "", false);
    }

    #[test]
    fn off_leaves_nothing() {
        let registry = &Memory::new();
        let before = registry.dump();
        assert_eq!(opens(registry, A), Opens::FileExplorer);
        on(registry, A);
        on(registry, A); // twice is the same as once
        off(registry, A);
        assert_eq!(registry.dump(), before);
        off(registry, A);
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn keys_that_were_there_stay() {
        let registry = &Memory::new();
        registry.make_key(KEYS[0]).unwrap();
        registry.make_key(KEYS[1]).unwrap();
        let before = registry.dump();
        on(registry, A);
        off(registry, A);
        assert_eq!(registry.dump(), before);

        on(registry, A);
        let own = (
            r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell",
            "X",
        );
        let value = Text::plain("somebody's");
        registry.set_text(own.0, own.1, &value).unwrap();
        off(registry, A);
        assert_eq!(registry.text(own.0, own.1).unwrap(), Some(value));
        assert_eq!(opens(registry, A), Opens::FileExplorer);
    }

    #[test]
    fn another_program_gets_the_key_back() {
        let registry = &Memory::new();
        other_program(registry);
        let before = registry.dump();
        let other = Opens::Other("Files.App.Launcher.exe".into());
        assert_eq!(opens(registry, A), other);
        off(registry, A);
        assert_eq!(registry.dump(), before, "it is not ours to take out");
        on(registry, A);
        on(registry, B);
        assert_eq!(opens(registry, A), Opens::OtherBex(B.into()));
        off(registry, B);
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn another_program_can_take_it_from_bex() {
        let registry = &Memory::new();
        on(registry, A);
        other_program(registry);
        assert_eq!(
            opens(registry, A),
            Opens::Other("Files.App.Launcher.exe".into())
        );
        on(registry, A);
        off(registry, A);
        assert_eq!(
            opens(registry, A),
            Opens::Other("Files.App.Launcher.exe".into())
        );
    }

    #[test]
    fn the_last_copy_has_the_key() {
        let registry = &Memory::new();
        let before = registry.dump();
        on(registry, A);
        on(registry, B);
        assert_eq!(opens(registry, A), Opens::OtherBex(B.into()));
        off(registry, A);
        assert_eq!(opens(registry, B), Opens::ThisBex);
        off(registry, B);
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn a_moved_bex_keeps_the_key() {
        let registry = &Memory::new();
        let follow = |this: &str, gone: bool| {
            Key(registry)
                .follow_move(Path::new(this), |_| gone)
                .unwrap()
        };
        assert!(!follow(A, true), "it was never turned on");
        on(registry, A);
        assert!(!follow(B, false), "that one still exists");
        assert_eq!(opens(registry, A), Opens::ThisBex);
        assert!(!follow(&A.to_uppercase(), true));
        assert!(follow(B, true));
        assert_eq!(opens(registry, B), Opens::ThisBex);
        off(registry, B);
        assert_eq!(opens(registry, B), Opens::FileExplorer);

        other_program(registry);
        assert!(!follow(B, true), "that is somebody else's");
    }

    #[test]
    fn gone_is_only_what_is_certainly_gone() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("bex.exe");
        assert!(is_gone(&file));
        assert!(is_gone(&folder.path().join("no-folder").join("bex.exe")));
        std::fs::write(&file, "").unwrap();
        assert!(!is_gone(&file));
        #[cfg(windows)]
        assert!(!is_gone(Path::new(r"Q:\no-disk\bex.exe")));
    }

    #[test]
    fn where_it_can_stay() {
        let place = |exe: &str, kind, name: &str| {
            let temporary = [LocalPath::parse(r"C:\Users\sam\AppData\Local\Temp").unwrap()];
            place_of(&LocalPath::parse(exe).unwrap(), &temporary, |_| {
                (kind, name.into())
            })
        };
        use DriveKind::*;
        assert_eq!(place(A, Fixed, ""), ExePlace::Good);
        assert_eq!(place(A, Unknown, ""), ExePlace::Good);
        let zip = r"c:\users\sam\appdata\local\temp\7zO1\bex.exe";
        assert_eq!(place(zip, Removable, "E"), ExePlace::Temporary);
        let beside = r"C:\Users\sam\AppData\Local\Temporary\bex.exe";
        assert_eq!(place(beside, Fixed, ""), ExePlace::Good);
        let share = r"\\files01\tools";
        assert_eq!(
            place(r"\\files01\tools\bex\bex.exe", Network, share),
            ExePlace::Network(share.into())
        );
        for kind in [Removable, Optical] {
            let on = place(r"E:\bex.exe", kind, "USB Drive (E:)");
            assert_eq!(on, ExePlace::Removable("USB Drive (E:)".into()));
        }
        for (letters, is) in [(248, ExePlace::Good), (249, ExePlace::TooLong)] {
            let long = format!(r"C:\{}\bex.exe", "l".repeat(letters));
            assert_eq!(place(&long, Fixed, ""), is, "{}", long.len());
        }
    }

    #[test]
    fn any_path_that_windows_starts() {
        for exe in [r"C:\100%Lab\%TEMP%\bex.exe", r"\\files01\כלים\a b\bex.exe"] {
            let registry = &Memory::new();
            on(registry, exe);
            let command = registry.text(COMMAND, "").unwrap().unwrap();
            assert_eq!(command, Text::plain(format!("\"{exe}\"")));
        }
        let registry = &Memory::new();
        let before = registry.dump();
        let exe = format!(r"C:\{}\bex.exe", "l".repeat(260));
        let refused = Key(registry).turn_on(Path::new(&exe)).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::TooLong);
        assert_eq!(registry.dump(), before);
    }

    /// Only the two values that Windows needs, as a script of the company writes them.
    #[test]
    fn a_key_written_by_hand_counts() {
        for command in [A.to_owned(), format!("\"{A}\""), A.to_uppercase()] {
            let registry = &Memory::new();
            registry.make_key(COMMAND).unwrap();
            let write = |name, text: &str| registry.set_text(COMMAND, name, &Text::plain(text));
            write("", &command).unwrap();
            write(DELEGATE, "").unwrap();
            assert_eq!(opens(registry, A), Opens::ThisBex, "{command}");
            assert_eq!(
                opens(registry, B),
                Opens::Other(file_name(&command.replace('"', "")).into())
            );
            Key(registry).turn_off(Path::new(A)).unwrap();
            assert_eq!(opens(registry, A), Opens::FileExplorer);
        }
    }

    #[test]
    fn programs_are_named_by_their_file() {
        for (command, name) in [
            (
                r#""C:\Program Files\One\OneCommander.exe" /n "%1""#,
                "OneCommander.exe",
            ),
            (r"C:\Program Files\One\One.exe %1", "One.exe"),
            (r"%LOCALAPPDATA%\Files\Launcher.exe", "Launcher.exe"),
            ("explorer.exe", "explorer.exe"),
            ("tool /x", "tool"),
            ("\"", ""),
            ("", ""),
        ] {
            assert_eq!(file_name(program(command)), name, "{command}");
        }
    }
}
