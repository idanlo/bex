//! Putting a new `bex.exe` in the place of the one that runs.
//!
//! Windows lets nobody write to a program that runs, nor delete it, but it can have a second name. So the old file gets
//! one, and then the new file takes the first name in a single step, which Windows allows because the old one still has a
//! name left. At every moment there is a whole `bex.exe` under that name. Every Bex that runs from the old file goes on
//! with it, however many there are. A later start deletes it.
//!
//! On a disk that knows no second names (FAT, some shares) the old file is moved aside and the new one put in its place,
//! and the old one is moved back if that fails. Only there is a moment without a `bex.exe`.
//!
//! | Beside `bex.exe` | |
//! | --- | --- |
//! | `bex-new.exe` | The new one, until it has the place |
//! | `bex.exe.old`, `bex.exe.old2` to `bex.exe.old9` | Old ones that something may still run from |
//! | `bex.exe.updating` | Empty. Keeps two Bex from doing this at once, and is gone when the one that made it ends |
//!
//! `tools/installer/bex.nsi` deletes them by these names.

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use sha2::{Digest as _, Sha256};

use crate::{
    fetch::hex,
    offer::{NewExe, Version},
};

/// Nobody keeps a Bex running over so many updates.
const MOST_OLD: usize = 9;
/// So long the new `bex.exe` may take to say its version. On a PC without internet, Windows took 24 seconds to let a new
/// `bex.exe` start for the first time (README.md, "Getting it"), and that wait is over once it is in place.
const PATIENCE: Duration = Duration::from_secs(180);
/// So long one Bex waits until another one that updates the same file is done.
const PATIENCE_FOR_ANOTHER: Duration = Duration::from_secs(300);

/// `bex.exe` and the names beside it, while nobody else changes them. Dropping it removes what was not put in place.
#[derive(Debug)]
pub struct Place {
    exe: PathBuf,
    new: PathBuf,
    _lock: Lock,
}

impl Place {
    /// `PermissionDenied` when the person may not change the folder or `bex.exe`. Leaves nothing behind.
    pub fn take(exe: &Path) -> io::Result<Self> {
        let place = Self {
            exe: exe.to_owned(),
            new: new_name(exe),
            _lock: Lock::take(exe)?,
        };
        // One may be allowed to add files here and not to change them.
        may_be_renamed(exe)?;
        Ok(place)
    }

    /// Whether this one is `bex.exe` already.
    pub fn holds(&self, new: &NewExe) -> bool {
        let is_it = || -> io::Result<bool> {
            let mut file = File::open(&self.exe)?;
            if file.metadata()?.len() != new.size {
                return Ok(false);
            }
            let (mut hash, mut buffer) = (Sha256::new(), vec![0; 256 << 10]);
            loop {
                match io::Read::read(&mut file, &mut buffer)? {
                    0 => return Ok(hex(&hash.finalize()) == new.sha256),
                    read => hash.update(&buffer[..read]),
                }
            }
        };
        is_it().unwrap_or(false)
    }

    /// The version of the `bex.exe` that is there now, which needn't be the one that runs. `None` when it can't be read.
    pub fn version(&self) -> Option<Version> {
        version_in(&fs::read(&self.exe).ok()?)
    }

    /// An empty file for the new one.
    pub fn new_file(&self) -> io::Result<File> {
        remove(&self.new)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.new)
    }

    pub fn new_path(&self) -> &Path {
        &self.new
    }

    /// The new file becomes `bex.exe`. After an error `bex.exe` is the one from before.
    pub fn swap(&self) -> io::Result<()> {
        let old = self.free_name()?;
        if fs::hard_link(&self.exe, &old).is_ok() {
            match patiently(|| fs::rename(&self.new, &self.exe)) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    log::info!("update: not in one step: {error}");
                    remove(&old)?;
                }
            }
        }
        patiently(|| fs::rename(&self.exe, &old))?;
        patiently(|| fs::rename(&self.new, &self.exe)).inspect_err(|_| {
            if let Err(error) = patiently(|| fs::rename(&old, &self.exe)) {
                log::error!("update: bex.exe is {} now: {error}", old.display());
            }
        })
    }

    /// A name for the old one. Something may still run from the one before.
    fn free_name(&self) -> io::Result<PathBuf> {
        old_names(&self.exe)
            .find(|name| remove(name).is_ok())
            .ok_or_else(|| ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Err(error) = patiently(|| remove(&self.new)) {
            log::info!("update: {} stays: {error}", self.new.display());
        }
    }
}

/// Deletes the old `bex.exe` of an earlier update that nothing runs from any more, and what an interrupted one has
/// left. Touches nothing when there is no such file, as nearly always.
pub fn tidy() {
    if let Ok(exe) = bex_platform::win_e::this_exe() {
        tidy_beside(&exe);
    }
}

pub fn tidy_beside(exe: &Path) {
    let is_there = |path: &Path| path.symlink_metadata().is_ok();
    let old: Vec<_> = old_names(exe).filter(|name| is_there(name)).collect();
    if old.is_empty() && !is_there(&new_name(exe)) {
        return;
    }
    // It removes the new one when it goes. While another Bex is at it, everything is in use.
    let Ok(_place) = Place::take(exe) else { return };
    for name in old {
        match remove(&name) {
            Ok(()) => log::info!("update: {} is deleted", name.display()),
            Err(error) => log::info!("update: {} stays: {error}", name.display()),
        }
    }
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    let mut name = exe.file_name().map_or_else(OsString::new, OsString::from);
    name.push(end);
    exe.with_file_name(name)
}

/// Not a name with "update", "setup", "install" or "patch" in it: Windows asks for an administrator before it starts a program
/// that is called so and has no manifest (seen in a VM). Ours has one, but nothing should hang on that.
fn new_name(exe: &Path) -> PathBuf {
    let mut name = exe.file_stem().map_or_else(OsString::new, OsString::from);
    name.push("-new.exe");
    exe.with_file_name(name)
}

fn old_names(exe: &Path) -> impl Iterator<Item = PathBuf> {
    (1..=MOST_OLD).map(move |number| match number {
        1 => beside(exe, ".old"),
        number => beside(exe, &format!(".old{number}")),
    })
}

/// `FileVersion` in the version information of a program: the name, a zero, padding, the version, a zero, all in UTF-16. As
/// `tools/sign-update` reads it. Starting the file to ask it wouldn't do: a Bex from before this crate opens a window.
fn version_in(exe: &[u8]) -> Option<Version> {
    const NAME: &str = "FileVersion";
    let name: Vec<u8> = (NAME.encode_utf16().chain([0]))
        .flat_map(u16::to_le_bytes)
        .collect();
    let letters = |bytes: &[u8]| -> String {
        let units = bytes.as_chunks::<2>().0.iter();
        units
            .map(|unit| u16::from_le_bytes(*unit))
            .skip_while(|unit| *unit == 0)
            .take_while(|unit| *unit != 0)
            .map(|unit| char::from_u32(unit.into()).unwrap_or('?'))
            .collect()
    };
    exe.windows(name.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == name)
        .find_map(|(at, _)| {
            let rest = &exe[at + name.len()..];
            letters(&rest[..rest.len().min(100)]).parse().ok()
        })
}

/// It is good when there was nothing.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// A virus scanner opens what was just written or started, for a moment.
fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..9 {
        if let Ok(done) = act() {
            return Ok(done);
        }
        sleep(Duration::from_millis(200));
    }
    act()
}

/// Keeps others away as long as it is open. Windows deletes the file with the handle, whatever ends this process.
#[derive(Debug)]
struct Lock {
    _file: File,
    #[cfg(not(windows))]
    path: PathBuf,
}

impl Lock {
    fn take(exe: &Path) -> io::Result<Self> {
        let path = beside(exe, ".updating");
        let until = Instant::now() + PATIENCE_FOR_ANOTHER;
        loop {
            match Self::open(&path) {
                Err(error) if is_taken(&error) && Instant::now() < until => {
                    sleep(Duration::from_secs(1));
                }
                result => return result,
            }
        }
    }

    #[cfg(windows)]
    fn open(path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_FLAG_DELETE_ON_CLOSE,
        };
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            // The folder may be open in a window.
            .attributes(FILE_ATTRIBUTE_HIDDEN.0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(path)?;
        Ok(Self { _file: file })
    }

    #[cfg(not(windows))]
    fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Self {
            _file: file,
            path: path.into(),
        })
    }
}

#[cfg(not(windows))]
impl Drop for Lock {
    fn drop(&mut self) {
        fs::remove_file(&self.path).ok();
    }
}

fn is_taken(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
        error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32)
    }
    #[cfg(not(windows))]
    {
        error.kind() == ErrorKind::AlreadyExists
    }
}

/// Opens it with the right that renaming needs, and changes nothing.
fn may_be_renamed(exe: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows::Win32::Storage::FileSystem::DELETE;
        OpenOptions::new().access_mode(DELETE.0).open(exe).map(drop)
    }
    #[cfg(not(windows))]
    exe.metadata().map(drop)
}

/// Starts a new `bex.exe` once, without a window, to hear its version. `None` when it doesn't end by itself in time, or not
/// well.
pub fn ask_version(exe: &Path) -> Option<String> {
    let mut command = Command::new(exe);
    command
        .arg(crate::VERSION_QUESTION)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW.0);
    }
    let until = Instant::now() + PATIENCE;
    // Patiently, for whoever doesn't start isn't tried again by itself, and a scanner may have the new file open right now.
    let mut child = patiently(|| command.spawn())
        .inspect_err(|error| log::warn!("update: the new bex.exe can't be started: {error}"))
        .ok()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => sleep(Duration::from_millis(50)),
            _ => {
                child.kill().ok();
                child.wait().ok();
                return None;
            }
        }
    };
    // It has ended, so everything it said is in the pipe.
    let mut said = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(child.stdout.take()?, 1000), &mut said).ok()?;
    if !status.success() {
        log::warn!("update: the new bex.exe ended with {status}");
        return None;
    }
    Some(String::from_utf8_lossy(&said).trim().to_owned())
}
