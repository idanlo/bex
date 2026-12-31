//! Replaces the content of a file and keeps everything else about it.
//!
//! `ReplaceFileW` does nearly the same, but it renames twice: when the PC loses power in between, there is no file with
//! the name. And it needs a finished file next to the old one, which nobody could delete in a folder that only takes
//! files. So this carries over by itself what belongs to the file, and ends with one rename.

use std::{
    ffi::c_void,
    fs::File,
    io::{self, Seek as _, Write},
    os::windows::{
        fs::{MetadataExt as _, OpenOptionsExt as _},
        io::{AsRawHandle, OwnedHandle},
    },
};

use bex_core::{
    backend::Sink,
    entry::Time,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::*,
    Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, PSECURITY_DESCRIPTOR,
        SetKernelObjectSecurity,
    },
    Storage::FileSystem::*,
    System::SystemServices::FILE_PERSISTENT_ACLS,
};

use super::{
    disk::open,
    error,
    file_ops::{can_replace, doom, drop_partial, give_name, set_raw, spare, volume},
    pcwstr, text,
};
use crate::{
    fast_ops::partial_of,
    rewrite::dacl::{Dacl, keep_inherited},
    unfinished::Note,
};

/// What a program may set. The others say something about how the file is stored.
const ATTRIBUTES: u32 = FILE_ATTRIBUTE_HIDDEN.0
    | FILE_ATTRIBUTE_SYSTEM.0
    | FILE_ATTRIBUTE_ARCHIVE.0
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0;

pub struct Rewrite {
    file: Option<File>,
    /// It disappears when it is closed, see [`doom`].
    doomed: bool,
    partial: LocalPath,
    to: LocalPath,
    created: u64,
    attributes: u32,
    note: Option<Note>,
}

impl Rewrite {
    pub fn begin(to: &LocalPath, size: u64) -> Result<Self> {
        can_replace(to)?;
        let has_permissions = match volume(to) {
            Ok(volume) => volume.flags & FILE_PERSISTENT_ACLS != 0,
            Err(e) => {
                log::debug!("not known whether this disk has permissions: {e}");
                true
            }
        };
        let read_control = if has_permissions { READ_CONTROL.0 } else { 0 };
        let old = File::from(open(
            to,
            read_control | FILE_READ_ATTRIBUTES.0,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?);
        let about = old.metadata()?;
        let permissions = match has_permissions {
            true => permissions(&old)?,
            false => None,
        };

        let partial = partial_of(to)?;
        let note = Note::partial(&partial, size, Time::UNKNOWN);
        let is_encrypted = about.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 != 0;
        let make = |more: u32| {
            let mut options = File::options();
            options
                .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0 | more)
                .create_new(true)
                .write(true)
                // Nobody opens it before it has its permissions: they could go on reading.
                .share_mode(0);
            if is_encrypted {
                options.attributes(FILE_ATTRIBUTE_ENCRYPTED.0);
            }
            options.open(partial.to_path_buf()).map_err(Error::from)
        };
        // On a share where people may change files and not permissions, only the second one works.
        let file = match permissions.is_some().then(|| make(WRITE_DAC.0)) {
            Some(Err(e)) if e.kind() == ErrorKind::AccessDenied => make(0),
            Some(made) => made,
            None => make(0),
        }?;
        let sink = Self {
            doomed: doom(handle(&file)).is_ok(),
            file: Some(file),
            partial,
            to: to.clone(),
            created: about.creation_time(),
            attributes: about.file_attributes() & ATTRIBUTES,
            note: Some(note),
        };
        let Some(file) = &sink.file else {
            return Err(closed().into());
        };
        if let Some(permissions) = permissions {
            carry_over(permissions, file)?;
        }
        if is_encrypted && file.metadata()?.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 == 0 {
            return Err(Error::new(ErrorKind::AccessDenied)
                .with_text("the file is encrypted, and a new one here would not be"));
        }
        // So that a full disk is noticed now. `commit` cuts it to what really came.
        file.set_len(size)?;
        Ok(sink)
    }

    fn file(&self) -> io::Result<&File> {
        self.file.as_ref().ok_or_else(closed)
    }

    fn finish(&mut self) -> Result<()> {
        let mut file = self.file()?;
        let end = file.stream_position()?;
        if file.metadata()?.len() != end {
            file.set_len(end)?;
        }
        let names = streams(&self.to)?;
        if !names.is_empty() {
            // Nobody can open another stream of a file that is about to go.
            if self.doomed {
                spare(handle(self.file()?))?;
                self.doomed = false;
            }
            let copied = names
                .iter()
                .try_for_each(|name| copy_stream(&self.to, &self.partial, name));
            self.doomed = doom(handle(self.file()?)).is_ok();
            copied?;
        }
        let file = self.file()?;
        file.sync_all()?;
        // After the last byte, or Windows would mark it as changed once more. Zero leaves the dates as they are.
        let about = FILE_BASIC_INFO {
            FileAttributes: match self.attributes {
                0 => FILE_ATTRIBUTE_NORMAL.0,
                attributes => attributes,
            },
            ..Default::default()
        };
        set_raw(handle(file), FileBasicInfo, &about)
    }
}

/// Only when the file has its name: until then [`crate::unfinished`] knows a file that was left behind by when it was
/// made.
fn set_created(file: &LocalPath, created: u64) -> Result<()> {
    let file = open(file, FILE_WRITE_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)?;
    let about = FILE_BASIC_INFO {
        CreationTime: created as i64,
        ..Default::default()
    };
    set_raw(HANDLE(file.as_raw_handle()), FileBasicInfo, &about)
}

fn closed() -> io::Error {
    io::Error::other("the file is closed")
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

impl Write for Rewrite {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.file()?.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // `commit` does it
    }
}

impl Sink for Rewrite {
    fn commit(mut self: Box<Self>) -> Result<()> {
        self.finish()?;
        let about = self.file()?.metadata()?;
        if let Some(note) = &self.note {
            note.complete(&self.partial, about.len(), Time::from(about.modified()?));
        }
        if self.doomed {
            spare(handle(self.file()?))?;
            self.doomed = false;
        }
        let file = OwnedHandle::from(self.file.take().ok_or_else(closed)?);
        give_name(file, &self.partial, &self.to, true)?;
        self.note = None;
        self.partial = self.to.clone(); // nothing left to clean up
        if let Err(e) = set_created(&self.to, self.created) {
            log::warn!("a file that was written anew has a new date of creation: {e}"); // the content is there
        }
        Ok(())
    }
}

impl Drop for Rewrite {
    fn drop(&mut self) {
        if let Some(file) = &self.file
            && !self.doomed
        {
            // Nobody may be able to when it is closed.
            self.doomed = doom(handle(file)).is_ok();
        }
        self.file = None;
        if self.partial != self.to
            && !self.doomed
            && let Some(note) = self.note.take()
        {
            drop_partial(&self.partial, note);
        }
    }
}

/// What Windows says about who may do what with a file, as it wants it back. `None` if there is no such thing here.
fn permissions(file: &File) -> Result<Option<Vec<u32>>> {
    let mut size = 1024;
    loop {
        // The structure has to begin where a number may.
        let mut room = vec![0u32; size as usize / 4 + 1];
        let mut needed = 0;
        // SAFETY: the handle is open, and Windows is told how much room there is.
        let asked = unsafe {
            GetKernelObjectSecurity(
                handle(file),
                DACL_SECURITY_INFORMATION.0,
                Some(PSECURITY_DESCRIPTOR(room.as_mut_ptr().cast::<c_void>())),
                size,
                &mut needed,
            )
        };
        match asked.map_err(error) {
            Ok(()) => return Ok(Some(room)),
            Err(e) if e.code() == Some(ERROR_INSUFFICIENT_BUFFER.0) && needed > size => {
                size = needed;
            }
            // A server that has none.
            Err(e) if e.kind() == ErrorKind::Unsupported => return Ok(None),
            Err(e) => return Err(e),
        }
    }
}

fn parsed(descriptor: &[u32]) -> Result<Dacl> {
    let bytes: Vec<u8> = descriptor.iter().flat_map(|n| n.to_le_bytes()).collect();
    Dacl::parse(&bytes).ok_or_else(|| Error::other("Windows' answer about permissions is damaged"))
}

/// Gives a new file the permissions of the old one, and looks whether it has them.
fn carry_over(descriptor: Vec<u32>, file: &File) -> Result<()> {
    let wanted = parsed(&descriptor)?;
    let now = || -> Result<Option<Dacl>> {
        permissions(file)?
            .map(|descriptor| parsed(&descriptor))
            .transpose()
    };
    if now()?.as_ref() == Some(&wanted) {
        return Ok(()); // both have what the folder gives them
    }
    let mut bytes: Vec<u8> = descriptor.iter().flat_map(|n| n.to_le_bytes()).collect();
    keep_inherited(&mut bytes);
    let (numbers, _) = bytes.as_chunks();
    let mut descriptor: Vec<u32> = numbers.iter().map(|n| u32::from_le_bytes(*n)).collect();
    // SAFETY: the handle is open. The descriptor is the one that Windows gave for the old file, whole and in one piece,
    // with one bit of its flags set, and `parsed` has found its list to be inside of it.
    let set = unsafe {
        SetKernelObjectSecurity(
            handle(file),
            DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR(descriptor.as_mut_ptr().cast::<c_void>()),
        )
    }
    .map_err(error);
    if now()?.is_some_and(|now| now.lets_the_same(&wanted)) {
        return Ok(());
    }
    let why = match set {
        Ok(()) => "the server changed them".to_owned(),
        Err(e) => e.to_string(),
    };
    Err(Error::new(ErrorKind::AccessDenied)
        .with_text(format!("the permissions can't be carried over: {why}")))
}

/// The names of the streams beside the content: `:Zone.Identifier:$DATA`.
fn streams(file: &LocalPath) -> Result<Vec<String>> {
    let path = file.to_win32();
    let mut found = WIN32_FIND_STREAM_DATA::default();
    let data = (&raw mut found).cast::<c_void>();
    // SAFETY: the path ends with a zero, and Windows fills the structure of this level.
    let search = unsafe { FindFirstStreamW(pcwstr(&path), FindStreamInfoStandard, data, None) };
    let search = match search.map_err(error) {
        Ok(search) => search,
        // A disk or a server that doesn't know streams.
        Err(e) if matches!(e.code(), Some(38 | 1 | 50 | 87)) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    let ended = loop {
        let name = text(&found.cStreamName);
        if name != "::$DATA" {
            names.push(name);
        }
        // SAFETY: as above, and the search is open until it is closed below.
        if let Err(e) = unsafe { FindNextStreamW(search, data) } {
            break error(e);
        }
    };
    // SAFETY: opened above and not used again.
    let _ = unsafe { FindClose(search) };
    match ended.code() {
        Some(38) => Ok(names), // ERROR_HANDLE_EOF
        _ => Err(ended),
    }
}

fn copy_stream(from: &LocalPath, to: &LocalPath, name: &str) -> Result<()> {
    let at = |file: &LocalPath| {
        let mut path = file.to_path_buf().into_os_string();
        path.push(name);
        path
    };
    let mut from = File::open(at(from))?;
    let mut to = File::options().write(true).create_new(true).open(at(to))?;
    io::copy(&mut from, &mut to)?;
    to.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::windows::fs::MetadataExt, process::Command};

    use super::*;

    struct Temp(tempfile::TempDir);

    impl Temp {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn at(&self, name: &str) -> LocalPath {
            LocalPath::from_path(&self.0.path().join(name)).unwrap()
        }

        /// This folder through the share of its disk, if there is a way to it.
        fn on_share(&self) -> Option<LocalPath> {
            let text = self.0.path().to_str().unwrap();
            let there = format!(r"\\localhost\{}${}", &text[..1], &text[2..]);
            let there = LocalPath::parse(&there).unwrap();
            fs::metadata(there.to_path_buf())
                .inspect_err(|e| eprintln!("skipped, there is no {there}: {e}"))
                .ok()
                .map(|_| there)
        }
    }

    fn icacls(path: &LocalPath, args: &[&str]) -> String {
        let done = Command::new("icacls")
            .arg(path.to_path_buf())
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
        // The first line begins with the path, which differs between the disk and the share.
        let text = String::from_utf8_lossy(&done.stdout).into_owned();
        text.replace(&*path.display(), "")
    }

    fn user() -> String {
        std::env::var("USERNAME").unwrap()
    }

    fn stream(file: &LocalPath, name: &str) -> std::path::PathBuf {
        format!("{}:{name}", file.display()).into()
    }

    fn save(file: &LocalPath, content: &[u8]) -> Result<()> {
        let mut sink = rewrite(file, content.len() as u64)?;
        sink.write_all(content)?;
        sink.commit()
    }

    fn rewrite(file: &LocalPath, size: u64) -> Result<Box<dyn Sink>> {
        crate::rewrite(file, size)
    }

    fn names(folder: &LocalPath) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder.to_path_buf())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn everything_is_kept(folder: &LocalPath) {
        let restricted: &[&str] = &[
            "/inheritance:r",
            "/grant",
            &format!("{}:F", user()),
            "/deny",
            "*S-1-5-32-546:(R)", // guests
        ];
        let added: &[&str] = &["/grant", "*S-1-5-32-546:(R)"];
        for (name, args) in [
            ("same", &[][..]),
            ("added", added),
            ("restricted", restricted),
        ] {
            let file = folder.join(name).unwrap();
            fs::write(file.to_path_buf(), "the old content").unwrap();
            fs::write(stream(&file, "more"), vec![7; 100_000]).unwrap();
            fs::write(stream(&file, "none"), "").unwrap();
            fs::write(
                stream(&file, "Zone.Identifier"),
                "[ZoneTransfer]\r\nZoneId=3",
            )
            .unwrap();
            if !args.is_empty() {
                icacls(&file, args);
            }
            let hidden = Command::new("attrib")
                .arg("+h")
                .arg(file.to_path_buf())
                .status();
            assert!(hidden.unwrap().success());
            let before = fs::metadata(file.to_path_buf()).unwrap();
            let allowed = icacls(&file, &[]);
            std::thread::sleep(std::time::Duration::from_millis(30));

            save(&file, b"new").unwrap();

            let after = fs::metadata(file.to_path_buf()).unwrap();
            assert_eq!(fs::read(file.to_path_buf()).unwrap(), b"new");
            assert_eq!(icacls(&file, &[]), allowed, "{name}");
            assert_eq!(after.creation_time(), before.creation_time());
            assert!(after.last_write_time() > before.last_write_time());
            assert_eq!(after.file_attributes(), before.file_attributes());
            assert_eq!(fs::read(stream(&file, "more")).unwrap(), vec![7; 100_000]);
            assert_eq!(fs::read(stream(&file, "none")).unwrap(), b"");
            assert!(fs::read_to_string(stream(&file, "Zone.Identifier")).is_ok());
        }
        assert_eq!(names(folder), ["added", "restricted", "same"]);
    }

    #[test]
    fn a_file_keeps_everything_but_its_content() {
        let t = Temp::new();
        everything_is_kept(&t.at(""));
    }

    /// Only an administrator gets to this one.
    #[test]
    fn a_file_on_a_share_keeps_everything_but_its_content() {
        let t = Temp::new();
        if let Some(there) = t.on_share() {
            everything_is_kept(&there);
        }
    }

    /// One may add files to the folder, and change this one file in it.
    fn nothing_stays_behind(t: &Temp, there: &LocalPath) {
        let folder = t.at("box");
        fs::create_dir(folder.to_path_buf()).unwrap();
        let there = there.join("box").unwrap();
        for name in ["mine", "theirs"] {
            fs::write(folder.join(name).unwrap().to_path_buf(), "old").unwrap();
        }
        let user = user();
        let folder_only = format!("{user}:(OI)(CI)(RX,WD,AD,WEA,WA)");
        icacls(&folder, &["/inheritance:r", "/grant", &folder_only]);
        let mine = folder.join("mine").unwrap();
        icacls(&mine, &["/grant", &format!("{user}:M")]);

        let mine = there.join("mine").unwrap();
        let dropped = rewrite(&mine, 9).map(|mut sink| sink.write_all(b"half"));
        let after_drop = names(&folder);
        // Somebody has the old file open and lets nobody replace it: the last step fails.
        let mut late = rewrite(&mine, 3).unwrap();
        late.write_all(b"new").unwrap();
        let reader = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(mine.to_path_buf())
            .unwrap();
        let late = late.commit();
        let early = rewrite(&mine, 3).err();
        drop(reader);
        let after_failure = names(&folder);
        let unchanged = fs::read(mine.to_path_buf());
        let saved = save(&mine, b"new");
        let after_save = names(&folder);
        let theirs = rewrite(&there.join("theirs").unwrap(), 3).err();
        let after_all = names(&folder);
        let content = fs::read(mine.to_path_buf());
        icacls(&folder, &["/reset", "/T"]);

        dropped.unwrap().unwrap();
        let both = ["mine", "theirs"];
        assert_eq!(after_drop, both);
        assert_eq!(late.unwrap_err().kind(), ErrorKind::InUse);
        assert_eq!(early.unwrap().kind(), ErrorKind::InUse);
        assert_eq!(after_failure, both);
        assert_eq!(unchanged.unwrap(), b"old");
        saved.unwrap();
        assert_eq!(after_save, both);
        assert_eq!(theirs.unwrap().kind(), ErrorKind::AccessDenied);
        assert_eq!(after_all, both);
        assert_eq!(content.unwrap(), b"new");
    }

    #[test]
    fn a_folder_that_only_takes_files_has_no_leftover() {
        let t = Temp::new();
        nothing_stays_behind(&t, &t.at(""));
    }

    /// Only an administrator gets to this one.
    #[test]
    fn a_folder_on_a_share_that_only_takes_files_has_no_leftover() {
        let t = Temp::new();
        if let Some(there) = t.on_share() {
            nothing_stays_behind(&t, &there);
        }
    }

    /// `BEX_REWRITE_AT` is a folder on a stick or on a share where one may change files and not permissions. With
    /// `BEX_REWRITE_REFUSES=1` it has a file `restricted` in it, whose permissions can't be carried over.
    #[test]
    fn a_place_that_somebody_prepared() {
        let Ok(folder) = std::env::var("BEX_REWRITE_AT") else {
            return eprintln!("skipped, BEX_REWRITE_AT is not set");
        };
        let folder = LocalPath::parse(&folder).unwrap();
        let before = names(&folder);
        let plain = folder.join("plain").unwrap();
        fs::write(plain.to_path_buf(), "old").unwrap();
        save(&plain, b"new").unwrap();
        assert_eq!(fs::read(plain.to_path_buf()).unwrap(), b"new");
        fs::remove_file(plain.to_path_buf()).unwrap();
        if std::env::var_os("BEX_REWRITE_REFUSES").is_some() {
            let restricted = folder.join("restricted").unwrap();
            let old = fs::read(restricted.to_path_buf()).unwrap();
            let refused = save(&restricted, b"new").unwrap_err();
            eprintln!("refused: {refused}");
            assert_eq!(refused.kind(), ErrorKind::AccessDenied);
            assert_eq!(fs::read(restricted.to_path_buf()).unwrap(), old);
        }
        assert_eq!(names(&folder), before);
    }

    /// Not every edition of Windows can encrypt.
    #[test]
    fn what_is_encrypted_stays_encrypted() {
        let t = Temp::new();
        let file = t.at("secret");
        fs::write(file.to_path_buf(), "old").unwrap();
        // It doesn't know the long form of a path.
        let mut cipher = Command::new("cipher");
        cipher.args(["/e", "/a", "secret"]);
        let done = cipher.current_dir(t.0.path()).output();
        let is_encrypted = || {
            let about = fs::metadata(file.to_path_buf()).unwrap();
            about.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 != 0
        };
        if !is_encrypted() {
            return eprintln!("skipped, this Windows encrypts nothing: {done:?}");
        }
        save(&file, b"new").unwrap();
        assert!(is_encrypted());
        assert_eq!(fs::read(file.to_path_buf()).unwrap(), b"new");
    }
}
