//! The Mark of the Web: how Windows remembers that a file came from the internet, in a second stream of the file.
//!
//! SmartScreen and Office's Protected View only work for extracted files if they get the mark of their archive.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

use bex_core::{location::Location, name::NameRef};

/// Which extracted files get the mark of an archive that has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZonePolicy {
    /// None.
    None,
    /// Files that can run or carry macros: programs, scripts, shortcuts, Office documents, disk images, archives.
    /// Marking the others as well would cost a second file creation for each and protect nobody.
    #[default]
    Risky,
    /// All of them, as Explorer does.
    All,
}

/// The mark of an archive, to be passed on.
#[derive(Debug)]
pub(crate) struct Zone {
    stream: Vec<u8>,
    policy: ZonePolicy,
}

/// A mark is a few lines. Whatever is longer is something else.
const LONGEST: u64 = 64 * 1024;

fn stream_of(file: &Path) -> PathBuf {
    let mut path = OsString::from(file);
    path.push(":Zone.Identifier");
    path.into()
}

impl Zone {
    /// The mark of an archive file, or of the file on the disk that it is inside of.
    pub fn of(mut archive: &Location, policy: ZonePolicy) -> Option<Self> {
        while let Location::Archive { file, .. } = archive {
            archive = file;
        }
        let Location::Local(path) = archive else {
            return None;
        };
        if policy == ZonePolicy::None {
            return None;
        }
        let path = stream_of(&path.to_path_buf());
        let size = fs::metadata(&path).ok()?.len();
        let stream = (size <= LONGEST).then(|| fs::read(&path).ok()).flatten()?;
        // 3 is the internet, 4 sites that are known to be bad. The others are this computer and the local network.
        (zone_id(&stream)? >= 3).then_some(Self { stream, policy })
    }

    pub fn applies_to(&self, name: &str) -> bool {
        match self.policy {
            ZonePolicy::None => false,
            ZonePolicy::Risky => is_risky(name),
            ZonePolicy::All => true,
        }
    }

    pub fn mark(&self, file: &Path) -> io::Result<()> {
        fs::write(stream_of(file), &self.stream)
    }
}

fn zone_id(stream: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(stream);
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let right = key.trim().eq_ignore_ascii_case("ZoneId");
        right.then(|| value.trim().parse().ok()).flatten()
    })
}

/// Sorted, because it is searched that way.
const RISKY: [&str; 118] = [
    "7z",
    "a3x",
    "ace",
    "ade",
    "adp",
    "ahk",
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "arj",
    "asp",
    "aspx",
    "bas",
    "bat",
    "bz2",
    "cab",
    "cer",
    "chm",
    "cmd",
    "com",
    "cpl",
    "crt",
    "csh",
    "diagcab",
    "dll",
    "doc",
    "docm",
    "docx",
    "dot",
    "dotm",
    "dotx",
    "drv",
    "exe",
    "fxp",
    "gadget",
    "gz",
    "hlp",
    "hta",
    "htm",
    "html",
    "img",
    "inf",
    "ins",
    "iso",
    "isp",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "library-ms",
    "lnk",
    "lzh",
    "mad",
    "maf",
    "mam",
    "maq",
    "mar",
    "mdb",
    "mde",
    "mht",
    "mhtml",
    "msc",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "ocx",
    "one",
    "ops",
    "pcd",
    "pif",
    "potm",
    "potx",
    "ppam",
    "pps",
    "ppsm",
    "ppsx",
    "ppt",
    "pptm",
    "pptx",
    "prg",
    "ps1",
    "psc1",
    "psd1",
    "psm1",
    "py",
    "pyw",
    "rar",
    "rdp",
    "reg",
    "rtf",
    "scf",
    "scr",
    "sct",
    "search-ms",
    "settingcontent-ms",
    "shb",
    "svg",
    "sys",
    "tar",
    "tgz",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vhd",
    "vhdx",
    "website",
    "ws",
    "wsf",
    "xls",
    "xlsm",
    "xlsx",
    "zip",
];

/// Whether opening a file of this name can do more than show it.
fn is_risky(name: &str) -> bool {
    /// Excel, Access and zstd have too many to list.
    const STARTS: [&str; 3] = ["xl", "accd", "zst"];
    let extension = NameRef::new(name).extension();
    let extension = String::from_utf8_lossy(extension).to_ascii_lowercase();
    RISKY.binary_search(&extension.as_str()).is_ok()
        || STARTS.iter().any(|start| extension.starts_with(start))
        || extension == "xz"
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::path::LocalPath;
    use std::sync::Arc;

    #[test]
    fn risky_names() {
        for name in [
            "setup.exe",
            "SETUP.EXE",
            "a.b.js",
            "x.lnk",
            "plan.docx",
            "macros.xlsb",
            "disk.iso",
            "inner.zip",
            "logs.tar.gz",
            "x.wsf",
            "a.7z",
            "page.html",
            "a.xz",
        ] {
            assert!(is_risky(name), "{name}");
        }
        assert!(RISKY.is_sorted());
        for name in [
            "photo.jpg",
            "notes.txt",
            "exe",
            "readme.md",
            "song.mp3",
            "a.pdf",
            "x",
            "",
        ] {
            assert!(!is_risky(name), "{name}");
        }
    }

    #[test]
    fn marks_are_read_and_passed_on() {
        // Where files have no streams this makes a second file, which is as good for the test.
        let temp = tempfile::tempdir().unwrap();
        let archive = LocalPath::from_path(&temp.path().join("a.zip")).unwrap();
        fs::write(archive.to_path_buf(), "").unwrap();
        let at = Location::Local(archive.clone());
        let inside = Location::Archive {
            file: Arc::new(at.clone()),
            inner: "x/b.zip".into(),
        };
        assert!(Zone::of(&at, ZonePolicy::All).is_none());
        for (text, marked) in [
            (
                "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=about:internet\r\n",
                true,
            ),
            ("[ZoneTransfer]\r\nzoneid = 4", true),
            ("[ZoneTransfer]\r\nZoneId=0\r\n", false),
            ("", false),
        ] {
            fs::write(stream_of(&archive.to_path_buf()), text).unwrap();
            for at in [&at, &inside] {
                let zone = Zone::of(at, ZonePolicy::Risky);
                assert_eq!(zone.is_some(), marked, "{text}");
                assert!(Zone::of(at, ZonePolicy::None).is_none());
            }
        }
        fs::write(stream_of(&archive.to_path_buf()), "ZoneId=3").unwrap();
        let zone = Zone::of(&at, ZonePolicy::All).unwrap();
        assert!(zone.applies_to("photo.jpg"));
        let file = temp.path().join("photo.jpg");
        fs::write(&file, "x").unwrap();
        zone.mark(&file).unwrap();
        assert_eq!(fs::read(stream_of(&file)).unwrap(), b"ZoneId=3");
        assert_eq!(fs::read(&file).unwrap(), b"x");
    }
}
