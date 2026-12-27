//! What Win+E, and the folders that other programs open, open for this person (windows-shell.md, "Win+E" and "Folders from
//! other programs").
//!
//! Windows looks both up in the registry each time: a verb of a class of its own. A value of the person's own goes before
//! that of Windows, needs no administrator, and holds at once.
//!
//! The registry is the only place where Bex keeps this. What was there before is kept beside each command, in values whose
//! names begin with `Bex.`, whatever became of Bex.

use std::{
    io::ErrorKind::{NotFound, PermissionDenied},
    path::{Path, PathBuf},
};

use bex_core::{
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};

use crate::DriveKind;

/// One command that Windows looks up.
struct Verb {
    /// From the first that may have to be made down to the one with the command.
    keys: &'static [&'static str],
    /// What the command line has behind the program.
    arguments: &'static str,
    more: &'static [More],
}

/// A text that belongs to a [`Verb`] and is not in the key of its command.
struct More {
    key: &'static str,
    name: &'static str,
    text: &'static str,
    /// Under which name what was there before is kept, beside the command.
    before: &'static str,
}

impl Verb {
    fn command(&self) -> &'static str {
        self.keys[self.keys.len() - 1]
    }
}

const WIN_E: [Verb; 1] = [Verb {
    keys: &[
        r"Software\Classes\CLSID",
        r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}",
        r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell",
        r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow",
        r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command",
    ],
    arguments: "",
    more: &[],
}];

/// Behind the program when Windows starts it for a folder. Somebody may want to say which file to select there:
/// [`crate::show_in_folder`].
pub const FROM_WINDOWS: &str = "--from-windows";

/// `ProgrammaticAccessOnly` leaves out what is clicked in File Explorer, which would otherwise not get into any folder
/// without Bex.
macro_rules! folder_verb {
    ($class:literal, $verb:literal $(, $default:expr)?) => {
        Verb {
            keys: &[
                concat!(r"Software\Classes\", $class),
                concat!(r"Software\Classes\", $class, r"\shell"),
                concat!(r"Software\Classes\", $class, r"\shell\", $verb),
                concat!(r"Software\Classes\", $class, r"\shell\", $verb, r"\command"),
            ],
            arguments: r#" --from-windows "%1""#,
            more: &[
                More {
                    key: concat!(r"Software\Classes\", $class, r"\shell\", $verb),
                    name: "ProgrammaticAccessOnly",
                    text: "",
                    before: "Bex.BeforeProgrammaticAccessOnly",
                },
                $($default)?
            ],
        }
    };
}

/// The verb for programs that name none. The one of Windows here is "none", which leads to the class `Folder`.
macro_rules! default_verb {
    ($class:literal) => {
        More {
            key: concat!(r"Software\Classes\", $class, r"\shell"),
            name: "",
            text: "open",
            before: "Bex.BeforeDefault",
        }
    };
}

/// Only what is on a disk or a share. The class `Folder` would have Control Panel and the Recycle Bin in it too.
const FOLDERS: [Verb; 4] = [
    folder_verb!("Directory", "open", default_verb!("Directory")),
    folder_verb!("Directory", "explore"),
    folder_verb!("Drive", "open", default_verb!("Drive")),
    folder_verb!("Drive", "explore"),
];
/// Where the Files app registers itself for all folders.
const ALL_FOLDERS: &str = r"Software\Classes\Folder\shell\open\command";

/// The command line is the value without a name. Windows takes it only when this one is there and empty: its own has the
/// class that opens File Explorer in it.
const DELEGATE: &str = "DelegateExecute";
/// The program that Bex put there.
const EXE: &str = "Bex.Exe";
/// How many of [`Verb::keys`] Bex made, counted from the last.
const MADE: &str = "Bex.KeysMade";
const BEFORE: &str = "Bex.Before";
const BEFORE_DELEGATE: &str = "Bex.BeforeDelegateExecute";

/// What can be led to Bex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Win+E.
    WinE,
    /// A folder that another program opens, and "Show in folder".
    Folders,
}

/// What it opens.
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

impl Switch {
    /// Both.
    pub const ALL: [Self; 2] = [Self::WinE, Self::Folders];

    fn verbs(self) -> &'static [Verb] {
        match self {
            Self::WinE => &WIN_E,
            Self::Folders => &FOLDERS,
        }
    }

    fn key(self) -> Key<impl Registry> {
        Key(registry(), self)
    }

    /// Finds out what it opens. Blocks, for microseconds.
    pub fn opens(self) -> Result<Opens> {
        self.key().opens(&this_exe()?)
    }

    /// Lets it open this `bex.exe`. What was there is kept for [`Switch::turn_off`]. Blocks, for microseconds.
    ///
    /// For folders that is refused, with [`ErrorKind::Unsupported`], when `bex.exe` is not in a good [`place`]: without it no
    /// program could open a folder any more.
    pub fn turn_on(self) -> Result<()> {
        if self == Self::Folders && !matches!(place()?, ExePlace::Good | ExePlace::TooLong) {
            return Err(Error::new(ErrorKind::Unsupported));
        }
        self.key().turn_on(&this_exe()?)
    }

    /// Takes out what [`Switch::turn_on`] put in, and puts back what was there before. Nothing happens when it doesn't open
    /// this `bex.exe`. Blocks, for microseconds.
    pub fn turn_off(self) -> Result<()> {
        self.key().turn_off(&this_exe()?)
    }

    /// [`Switch::turn_off`] for an uninstaller, and for whoever has a dead one: also when it opens another `bex.exe` that is
    /// gone or can't be reached. Blocks, and for long when that one is on a server that is off.
    pub fn put_back(self) -> Result<()> {
        self.key().put_back(&this_exe()?, presence)
    }

    /// Call it at every start: when it opens a `bex.exe` that is gone, this one is taken for the same, moved or renamed, and
    /// is opened from now on. A copy that still exists stays, and so does one on a disk or a server that doesn't answer.
    ///
    /// Only a `bex.exe` in a good place takes over. From a share, a stick or a temporary folder it would soon be gone again,
    /// and then the next Bex could not even tell that this one is gone.
    ///
    /// Blocks, and for long when that server is off.
    pub fn follow_move(self) -> Result<Followed> {
        let is_well_placed = || Ok(place()? == ExePlace::Good);
        self.key()
            .follow_move(&this_exe()?, is_well_placed, presence)
    }
}

/// [`Switch::opens`] for Win+E.
pub fn opens() -> Result<Opens> {
    Switch::WinE.opens()
}

/// [`Switch::turn_on`] for Win+E.
pub fn turn_on() -> Result<()> {
    Switch::WinE.turn_on()
}

/// [`Switch::turn_off`] for Win+E.
pub fn turn_off() -> Result<()> {
    Switch::WinE.turn_off()
}

/// Takes back a [`turn_on`] that took the key from another copy of Bex: that one gets it again. When it isn't there any
/// more, this is [`turn_off`].
///
/// Blocks, and for long when that copy is on a server that is off. The key is turned off before that, so it holds also
/// when Bex ends meanwhile. Whoever turns it on meanwhile keeps it.
pub fn give_back(other: &Path) -> Result<()> {
    Switch::WinE.key().give_back(&this_exe()?, other, presence)
}

/// Why it doesn't work although it is a Bex's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dead {
    /// That `bex.exe` is not there any more.
    Gone,
    /// It is on a disk or a server that doesn't answer.
    Away,
}

/// Whether that `bex.exe` can't be started. Blocks, and for long when it is on a server that is off.
pub fn dead(exe: &Path) -> Option<Dead> {
    presence(exe).dead()
}

/// What [`Switch::follow_move`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Followed {
    /// Nothing that this Bex could do something about.
    Nothing,
    /// It is this Bex's now, since the one before is gone.
    Taken,
    /// It is another Bex's, which can't be started, and this one didn't take it.
    Dead(Dead),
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
    let mut kind = places::drive_kind(root);
    if root.is_unc() {
        return (kind, root.to_string());
    }
    // Such a letter is gone after the next sign-in, and the command with it.
    if kind == DriveKind::Fixed && places::is_substituted(root) {
        kind = DriveKind::Removable;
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

/// What can be said about a file that was there once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    There,
    /// Certainly not there any more.
    Gone,
    /// Its disk or its server doesn't answer.
    Away,
}

impl Presence {
    fn dead(self) -> Option<Dead> {
        match self {
            Self::There => None,
            Self::Gone => Some(Dead::Gone),
            Self::Away => Some(Dead::Away),
        }
    }
}

fn presence(file: &Path) -> Presence {
    match file.symlink_metadata() {
        Ok(_) => Presence::There,
        // Somebody may not look, but there is an answer.
        Err(error) if error.kind() == PermissionDenied => Presence::There,
        Err(error) if error.kind() == NotFound => {
            let root = file.ancestors().last().unwrap_or(file);
            match root.metadata() {
                Ok(_) => Presence::Gone,
                Err(_) => Presence::Away,
            }
        }
        Err(_) => Presence::Away,
    }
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

/// What `tools/installer/bex.nsi` writes for "Installed apps" in Windows' settings.
const INSTALLED: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Bex";

/// Lets "Installed apps" show the version of a `bex.exe` that was just updated. Does nothing when this one wasn't put there
/// by the installer. Blocks, for microseconds.
pub fn installed_version_is(exe: &Path, version: &str) -> Result<()> {
    set_installed_version(&registry(), exe, version)
}

fn set_installed_version(registry: &impl Registry, exe: &Path, version: &str) -> Result<()> {
    let exe = exe.to_string_lossy();
    let this = exe.rsplit_once('\\').map(|(folder, _)| folder);
    let installed = registry.text(INSTALLED, "InstallLocation")?;
    let is_this = installed
        .zip(this)
        .is_some_and(|(installed, this)| installed.text.eq_ignore_ascii_case(this));
    if !is_this {
        return Ok(());
    }
    let version = Text {
        text: version.into(),
        expands: false,
    };
    registry.set_text(INSTALLED, "DisplayVersion", &version)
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

struct Key<R>(R, Switch);

impl<R: Registry> Key<R> {
    /// The program that Bex put there, unless somebody else wrote over it since.
    fn bex(&self, verb: &Verb) -> Result<Option<PathBuf>> {
        let text =
            |name| -> Result<_> { Ok(self.0.text(verb.command(), name)?.map(|value| value.text)) };
        let (command, delegate, exe) = (text("")?, text(DELEGATE)?, text(EXE)?);
        Ok(exe.map(PathBuf::from).filter(|exe| {
            delegate.as_deref() == Some("") && command == command_line(exe, verb).ok()
        }))
    }

    /// The first command that isn't this Bex's says who has it.
    fn opens(&self, this: &Path) -> Result<Opens> {
        for verb in self.1.verbs() {
            let opens = match self.other_default(verb)? {
                Some(other) => other,
                None => self.opens_with(verb, this)?,
            };
            if opens == Opens::FileExplorer && self.1 == Switch::Folders {
                return self.program_of(ALL_FOLDERS, this);
            }
            if opens != Opens::ThisBex {
                return Ok(opens);
            }
        }
        Ok(Opens::ThisBex)
    }

    /// Another program put a verb of its own before "open".
    fn other_default(&self, verb: &Verb) -> Result<Option<Opens>> {
        for more in verb.more.iter().filter(|more| more.name.is_empty()) {
            let default = self
                .0
                .text(more.key, "")?
                .unwrap_or_else(|| Text::plain(""));
            if !["", "none", more.text].contains(&default.text.to_lowercase().as_str()) {
                let command = format!(r"{}\{}\command", more.key, default.text);
                let command = self.0.text(&command, "")?;
                let command = command.map(|value| value.text).unwrap_or_default();
                return Ok(Some(Opens::Other(file_name(program(&command)).into())));
            }
        }
        Ok(None)
    }

    fn opens_with(&self, verb: &Verb, this: &Path) -> Result<Opens> {
        match self.bex(verb)? {
            Some(exe) if is_same(&exe, this) => Ok(Opens::ThisBex),
            Some(exe) => Ok(Opens::OtherBex(exe)),
            None => self.program_of(verb.command(), this),
        }
    }

    fn program_of(&self, command: &str, this: &Path) -> Result<Opens> {
        // Without this value the one of Windows counts, and that is File Explorer whatever the command says.
        if self.0.text(command, DELEGATE)?.is_none() {
            return Ok(Opens::FileExplorer);
        }
        let command = self.0.text(command, "")?.unwrap_or_else(|| Text::plain(""));
        let program = program(&command.text);
        // Somebody wrote it by hand, or a script of the company did.
        if is_same(Path::new(program), this) {
            return Ok(Opens::ThisBex);
        }
        Ok(Opens::Other(file_name(program).into()))
    }

    /// All or nothing.
    fn turn_on(&self, this: &Path) -> Result<()> {
        let turned = (self.1.verbs().iter()).try_for_each(|verb| self.turn_on_verb(verb, this));
        if turned.is_err() {
            self.turn_off(this).ok();
        }
        turned
    }

    fn turn_on_verb(&self, verb: &Verb, this: &Path) -> Result<()> {
        let line = command_line(this, verb)?;
        let command = verb.command();
        let was_bex = self.bex(verb)?.is_some();
        // Only the first keys can be missing, never one between two others.
        let mut made = 0;
        for key in verb.keys {
            made += u32::from(self.0.make_key(key)?);
        }
        if self.0.number(command, MADE)?.is_none() {
            self.0.set_number(command, MADE, made)?;
        }
        // From one Bex to the next, what was there before is what was there before the first.
        if !was_bex {
            for (from, to) in [("", BEFORE), (DELEGATE, BEFORE_DELEGATE)] {
                self.keep((command, from), (command, to))?;
            }
        }
        for more in verb.more {
            if !was_bex || !self.is_ours(more)? {
                self.keep((more.key, more.name), (command, more.before))?;
            }
        }
        let exe = Text::plain(this.to_string_lossy());
        self.0.set_text(command, EXE, &exe)?;
        self.0.set_text(command, "", &Text::plain(line))?;
        // From here on the command counts, and `turn_off` finds it when something below is refused.
        self.0.set_text(command, DELEGATE, &Text::plain(""))?;
        // The default verb leads all folders here, so not before there is a command.
        for more in verb.more {
            let text = Text::plain(more.text);
            self.0.set_text(more.key, more.name, &text)?;
        }
        Ok(())
    }

    fn is_ours(&self, more: &More) -> Result<bool> {
        let now = self.0.text(more.key, more.name)?;
        Ok(now.is_some_and(|now| now.text == more.text))
    }

    /// Makes the second value what the first one is, also when that isn't there.
    fn keep(&self, from: (&str, &str), to: (&str, &str)) -> Result<()> {
        match self.0.text(from.0, from.1)? {
            Some(value) => self.0.set_text(to.0, to.1, &value),
            None => self.0.remove_value(to.0, to.1),
        }
    }

    fn turn_off(&self, this: &Path) -> Result<()> {
        // Backwards: the first one made the keys that the others are in.
        for verb in self.1.verbs().iter().rev() {
            if self.opens_with(verb, this)? == Opens::ThisBex {
                self.turn_off_verb(verb)?;
            }
        }
        Ok(())
    }

    fn turn_off_verb(&self, verb: &Verb) -> Result<()> {
        let command = verb.command();
        for more in verb.more {
            // Another program may have written over it since.
            if self.is_ours(more)? {
                self.keep((command, more.before), (more.key, more.name))?;
            }
        }
        for (to, from) in [(DELEGATE, BEFORE_DELEGATE), ("", BEFORE)] {
            self.keep((command, from), (command, to))?;
        }
        let made = self.0.number(command, MADE)?.unwrap_or(0) as usize;
        let before = verb.more.iter().map(|more| more.before);
        for name in before.chain([BEFORE, BEFORE_DELEGATE, EXE, MADE]) {
            self.0.remove_value(command, name)?;
        }
        for key in verb.keys.iter().rev().take(made) {
            if !self.0.remove_empty_key(key)? {
                break;
            }
        }
        Ok(())
    }

    /// The first `bex.exe` that is opened and isn't this one.
    fn other_bex(&self, this: &Path) -> Result<Option<PathBuf>> {
        for verb in self.1.verbs() {
            if let Some(exe) = self.bex(verb)?.filter(|exe| !is_same(exe, this)) {
                return Ok(Some(exe));
            }
        }
        Ok(None)
    }

    fn put_back(&self, this: &Path, presence: impl Fn(&Path) -> Presence) -> Result<()> {
        self.turn_off(this)?;
        match self.other_bex(this)? {
            Some(exe) if presence(&exe).dead().is_some() => self.turn_off(&exe),
            _ => Ok(()),
        }
    }

    fn give_back(
        &self,
        this: &Path,
        other: &Path,
        presence: impl Fn(&Path) -> Presence,
    ) -> Result<()> {
        if self.opens(this)? != Opens::ThisBex {
            return Ok(());
        }
        self.turn_off(this)?;
        let left = self.opens(this)?;
        if presence(other) == Presence::There && self.opens(this)? == left {
            self.turn_on(other)?;
        }
        Ok(())
    }

    fn follow_move(
        &self,
        this: &Path,
        is_well_placed: impl Fn() -> Result<bool>,
        presence: impl Fn(&Path) -> Presence,
    ) -> Result<Followed> {
        let Some(exe) = self.other_bex(this)? else {
            return Ok(Followed::Nothing);
        };
        Ok(match presence(&exe).dead() {
            Some(Dead::Gone) if is_well_placed()? => {
                self.turn_on(this)?;
                Followed::Taken
            }
            Some(dead) => Followed::Dead(dead),
            None => Followed::Nothing,
        })
    }
}

fn is_same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Windows starts no program with a longer path, with or without `\\\\?\\`: "Application not found".
const LONGEST: usize = 259;

/// The command line that starts this program.
///
/// Windows replaces `%1`, `%L` and the like in it, but only in what the program is told about itself. Which program it
/// starts, it reads before that. So a folder called `100%Lab` needs nothing, and a doubled `%%` would even be wrong.
fn command_line(exe: &Path, verb: &Verb) -> Result<String> {
    let exe = exe.to_string_lossy();
    if exe.encode_utf16().count() > LONGEST {
        return Err(Error::new(ErrorKind::TooLong));
    }
    Ok(format!("\"{exe}\"{}", verb.arguments))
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
    const KEYS: &[&str] = WIN_E[0].keys;
    const COMMAND: &str = KEYS[4];

    fn opens(registry: &Memory, this: &str) -> Opens {
        Key(registry, Switch::WinE).opens(Path::new(this)).unwrap()
    }

    fn on(registry: &Memory, this: &str) {
        Key(registry, Switch::WinE)
            .turn_on(Path::new(this))
            .unwrap();
        assert_eq!(opens(registry, this), Opens::ThisBex);
    }

    fn off(registry: &Memory, this: &str) {
        Key(registry, Switch::WinE)
            .turn_off(Path::new(this))
            .unwrap();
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
        let follow = |this: &str, presence| {
            Key(registry, Switch::WinE)
                .follow_move(Path::new(this), || Ok(true), |_| presence)
                .unwrap()
        };
        let (there, gone, away) = (Presence::There, Presence::Gone, Presence::Away);
        assert_eq!(follow(A, gone), Followed::Nothing, "it was never turned on");
        on(registry, A);
        assert_eq!(follow(B, there), Followed::Nothing);
        assert_eq!(follow(B, away), Followed::Dead(Dead::Away));
        assert_eq!(opens(registry, A), Opens::ThisBex);
        assert_eq!(follow(&A.to_uppercase(), gone), Followed::Nothing);
        assert_eq!(follow(B, gone), Followed::Taken);
        assert_eq!(opens(registry, B), Opens::ThisBex);
        off(registry, B);
        assert_eq!(opens(registry, B), Opens::FileExplorer);

        other_program(registry);
        assert_eq!(
            follow(B, gone),
            Followed::Nothing,
            "that is somebody else's"
        );
    }

    /// The one from the share, the stick or the zip would leave a dead key behind, and the one on the PC gets it later.
    #[test]
    fn a_bex_that_cannot_stay_does_not_take_the_key() {
        let temporary = [LocalPath::parse(r"C:\Users\sam\AppData\Local\Temp").unwrap()];
        let well_placed = |exe: &str| {
            let place = place_of(&LocalPath::parse(exe).unwrap(), &temporary, |root| {
                let kind = match root.to_string().as_str() {
                    r"C:\" => DriveKind::Fixed,
                    r"E:\" => DriveKind::Removable,
                    r"D:\" => DriveKind::Optical,
                    _ => DriveKind::Network,
                };
                (kind, root.to_string())
            });
            Ok(place == ExePlace::Good)
        };
        let registry = &Memory::new();
        on(registry, A);
        let before = registry.dump();
        let follow = |this: &str| {
            Key(registry, Switch::WinE)
                .follow_move(Path::new(this), || well_placed(this), |_| Presence::Gone)
                .unwrap()
        };
        for this in [
            r"T:\bex.exe",
            r"\\files01\tools\bex.exe",
            r"E:\bex.exe",
            r"D:\bex.exe",
            r"C:\Users\sam\AppData\Local\Temp\7zO1\bex.exe",
        ] {
            assert_eq!(follow(this), Followed::Dead(Dead::Gone), "{this}");
            assert_eq!(registry.dump(), before, "{this}");
        }
        let kept = r"C:\Programs\bex.exe";
        assert_eq!(follow(kept), Followed::Taken);
        assert_eq!(opens(registry, kept), Opens::ThisBex);
    }

    #[test]
    fn another_copy_gets_the_key_back() {
        let registry = &Memory::new();
        let before = registry.dump();
        let give_back = |presence| {
            Key(registry, Switch::WinE)
                .give_back(Path::new(B), Path::new(A), |_| presence)
                .unwrap();
        };
        give_back(Presence::There);
        assert_eq!(registry.dump(), before, "it was not this Bex's to give");
        on(registry, A);
        let with_a = registry.dump();
        on(registry, B);
        give_back(Presence::There);
        assert_eq!(registry.dump(), with_a);
        off(registry, A);
        assert_eq!(registry.dump(), before);

        for presence in [Presence::Gone, Presence::Away] {
            on(registry, A);
            on(registry, B);
            give_back(presence);
            assert_eq!(registry.dump(), before, "no dead key is left behind");
        }

        // A server that is off takes its time. Bex may end meanwhile, or somebody turns it on again.
        on(registry, A);
        on(registry, B);
        let answers_late = |_: &Path| {
            assert_eq!(registry.dump(), before, "the key is off already");
            on(registry, B);
            Presence::There
        };
        Key(registry, Switch::WinE)
            .give_back(Path::new(B), Path::new(A), answers_late)
            .unwrap();
        assert_eq!(opens(registry, B), Opens::ThisBex);
    }

    #[test]
    fn gone_is_only_what_is_certainly_gone() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("bex.exe");
        assert_eq!(presence(&file), Presence::Gone);
        let in_no_folder = folder.path().join("no-folder").join("bex.exe");
        assert_eq!(presence(&in_no_folder), Presence::Gone);
        std::fs::write(&file, "").unwrap();
        assert_eq!(presence(&file), Presence::There);
        #[cfg(windows)]
        assert_eq!(presence(Path::new(r"Q:\no-disk\bex.exe")), Presence::Away);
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
        let refused = Key(registry, Switch::WinE)
            .turn_on(Path::new(&exe))
            .unwrap_err();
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
            Key(registry, Switch::WinE).turn_off(Path::new(A)).unwrap();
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

    const DIRECTORY: &str = r"Software\Classes\Directory";

    fn folders(registry: &Memory) -> Key<&Memory> {
        Key(registry, Switch::Folders)
    }

    /// As on a PC with OneDrive: its menus are in one of the two classes.
    fn with_onedrive() -> Memory {
        let registry = Memory::new();
        (&registry).make_key(DIRECTORY).unwrap();
        (&registry)
            .make_key(r"Software\Classes\Directory\shellex")
            .unwrap();
        registry
    }

    #[test]
    fn folders_open_in_bex_and_go_back() {
        let registry = &with_onedrive();
        let before = registry.dump();
        let (a, b) = (Path::new(A), Path::new(B));
        let key = folders(registry);
        assert_eq!(key.opens(a).unwrap(), Opens::FileExplorer);
        key.turn_on(a).unwrap();
        key.turn_on(a).unwrap();
        for class in ["Directory", "Drive"] {
            let shell = format!(r"Software\Classes\{class}\shell");
            let text = |key: &str, name| registry.text(key, name).unwrap().unwrap().text;
            assert_eq!(text(&shell, ""), "open");
            for verb in ["open", "explore"] {
                let verb = format!(r"{shell}\{verb}");
                assert_eq!(text(&verb, "ProgrammaticAccessOnly"), "");
                let command = format!(r"{verb}\command");
                assert_eq!(text(&command, DELEGATE), "");
                let line = format!(r#""{A}" {FROM_WINDOWS} "%1""#);
                assert_eq!(text(&command, ""), line);
            }
        }
        assert_eq!(key.opens(a).unwrap(), Opens::ThisBex);
        assert_eq!(opens(registry, A), Opens::FileExplorer, "Win+E is its own");
        key.turn_on(b).unwrap();
        assert_eq!(key.opens(a).unwrap(), Opens::OtherBex(B.into()));
        key.turn_off(a).unwrap();
        assert_eq!(key.opens(b).unwrap(), Opens::ThisBex);
        key.turn_off(b).unwrap();
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn another_program_for_folders_comes_back() {
        let registry = &with_onedrive();
        let key = folders(registry);
        let a = Path::new(A);
        let write = |key: &str, name, text: &str| {
            registry.make_key(key).unwrap();
            registry.set_text(key, name, &Text::plain(text)).unwrap();
        };
        write(ALL_FOLDERS, "", r#""C:\Files\Files.App.Launcher.exe" "%1""#);
        write(ALL_FOLDERS, DELEGATE, "");
        let files = Opens::Other("Files.App.Launcher.exe".into());
        assert_eq!(key.opens(a).unwrap(), files);
        let shell = r"Software\Classes\Directory\shell";
        let one = |key: &Key<&Memory>| {
            write(shell, "", "one");
            write(&format!(r"{shell}\one\command"), "", r#""C:\One.exe" "%1""#);
            assert_eq!(key.opens(a).unwrap(), Opens::Other("One.exe".into()));
        };
        one(&key);
        let before = registry.dump();
        key.turn_on(a).unwrap();
        assert_eq!(key.opens(a).unwrap(), Opens::ThisBex);
        key.turn_off(a).unwrap();
        assert_eq!(registry.dump(), before);

        // It takes them while Bex has them. Off leaves it alone, and nothing of Bex stays.
        registry.remove_value(shell, "").unwrap();
        key.turn_on(a).unwrap();
        one(&key);
        key.turn_off(a).unwrap();
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn folders_follow_a_moved_bex_and_an_uninstaller_leaves_nothing() {
        let registry = &with_onedrive();
        let before = registry.dump();
        let key = folders(registry);
        let (a, b) = (Path::new(A), Path::new(B));
        key.turn_on(a).unwrap();
        // It ended in the middle once.
        key.turn_off_verb(&FOLDERS[3]).unwrap();
        assert_eq!(key.opens(a).unwrap(), Opens::FileExplorer);
        let follow = |presence| key.follow_move(b, || Ok(true), |_| presence).unwrap();
        assert_eq!(follow(Presence::There), Followed::Nothing);
        assert_eq!(follow(Presence::Gone), Followed::Taken);
        assert_eq!(key.opens(b).unwrap(), Opens::ThisBex);

        key.put_back(a, |_| Presence::There).unwrap();
        assert_eq!(key.opens(b).unwrap(), Opens::ThisBex, "it is in use");
        for dead in [Presence::Gone, Presence::Away] {
            key.turn_on(b).unwrap();
            key.put_back(a, |_| dead).unwrap();
            assert_eq!(registry.dump(), before);
        }
        key.turn_on(a).unwrap();
        key.put_back(a, |_| Presence::There).unwrap();
        assert_eq!(registry.dump(), before);
    }

    #[test]
    fn only_the_installed_bex_gets_a_new_version_in_installed_apps() {
        let registry = &Memory::new();
        let text = |name| {
            let value = registry.text(INSTALLED, name).unwrap();
            value.map(|value| value.text)
        };
        let update = |exe: &str| set_installed_version(&registry, Path::new(exe), "0.1.8");
        let exe = r"C:\Users\a\AppData\Local\Programs\Bex\bex.exe";
        let before = registry.dump();
        update(exe).unwrap();
        assert_eq!(registry.dump(), before, "nothing is installed");

        for (name, value) in [
            ("InstallLocation", r"c:\users\a\AppData\Local\Programs\Bex"),
            ("DisplayVersion", "0.1.7"),
        ] {
            let value = Text {
                text: value.into(),
                expands: false,
            };
            registry.set_text(INSTALLED, name, &value).unwrap();
        }
        update(A).unwrap();
        assert_eq!(text("DisplayVersion").unwrap(), "0.1.7");
        update(exe).unwrap();
        assert_eq!(text("DisplayVersion").unwrap(), "0.1.8");
    }
}
