//! The Mark of the Web: how Windows remembers that a file came from the internet, in a second stream of the file.
//!
//! SmartScreen and Office's Protected View only work for extracted files if they get the mark of their archive.

use bex_core::{error::Result, location::Location, name::NameRef, path::LocalPath};
use bex_platform::ZoneMark;

/// Which extracted files get the mark of an archive that came from the internet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZonePolicy {
    /// None. For a person who has said that the archive can be trusted.
    None,
    /// All but plain text, pictures, sound and video, which can do no harm when they are opened. Faster for thousands of
    /// small files of these kinds, because Windows Defender looks at a file once more for its mark.
    Risky,
    /// All of them, as Explorer does.
    #[default]
    All,
}

/// The mark of an archive, to be passed on.
#[derive(Debug)]
pub(crate) struct Zone {
    mark: ZoneMark,
    policy: ZonePolicy,
}

impl Zone {
    /// The mark of an archive file, or of the file that it is inside of. Whatever comes from S3 comes from the internet.
    pub fn of(mut archive: &Location, policy: ZonePolicy) -> Option<Self> {
        if policy == ZonePolicy::None {
            return None;
        }
        while let Location::Archive { file, .. } = archive {
            archive = file;
        }
        let mark = match archive {
            Location::Local(path) => ZoneMark::read(path).unwrap_or_else(|e| {
                log::warn!("cannot tell whether an archive is from the internet: {e}");
                None
            }),
            Location::S3 { .. } => Some(ZoneMark::internet()),
            _ => None,
        };
        let mark = mark.filter(ZoneMark::is_blocked)?;
        Some(Self { mark, policy })
    }

    pub fn applies_to(&self, name: &str) -> bool {
        match self.policy {
            ZonePolicy::None => false,
            ZonePolicy::Risky => !is_harmless(name),
            ZonePolicy::All => true,
        }
    }

    pub fn mark(&self, file: &LocalPath) -> Result<()> {
        self.mark.write(file)
    }
}

/// What Windows only ever shows or plays. Sorted, because it is searched that way.
///
/// A list of what is dangerous would be wrong as soon as somebody installs one more program, so this is the other way
/// around, and whoever is in doubt is not on it: `csv` starts Excel, `pdf` and `svg` can carry scripts, `py` and `js`
/// run, and Visual Studio asks before it builds a marked project.
const HARMLESS: [&str; 44] = [
    "aac", "avi", "avif", "bmp", "c", "cc", "cpp", "cs", "css", "cxx", "flac", "gif", "go", "h",
    "heic", "hpp", "java", "jpeg", "jpg", "json", "jsonl", "kt", "log", "m4a", "m4v", "md", "mkv",
    "mov", "mp3", "mp4", "ogg", "opus", "png", "rs", "scss", "swift", "tif", "tiff", "toml", "txt",
    "wav", "webm", "webp", "yaml",
];

fn is_harmless(name: &str) -> bool {
    let extension = NameRef::new(name).extension();
    let extension = String::from_utf8_lossy(extension).to_ascii_lowercase();
    HARMLESS.binary_search(&extension.as_str()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::location::ConnId;
    use std::sync::Arc;

    #[test]
    fn only_names_that_are_known_are_harmless() {
        assert!(HARMLESS.is_sorted());
        for name in ["photo.jpg", "NOTES.TXT", "main.rs", "a.exe.log", "song.mp3"] {
            assert!(is_harmless(name), "{name}");
        }
        for name in [
            "setup.exe",
            "a.b.js",
            "x.lnk",
            "plan.docx",
            "macros.xlsb",
            "disk.iso",
            "inner.zip",
            "a.csv",
            "a.pdf",
            "a.svg",
            "a.reg",
            "a.one",
            "a.wll",
            "a.whatever",
            "txt",
            "x",
            "",
            "a.txt.",
            "a.txt ",
        ] {
            assert!(!is_harmless(name), "{name}");
        }
    }

    #[test]
    fn which_archives_have_a_mark() {
        let s3 = Location::S3 {
            conn: ConnId::new("c"),
            bucket: "b".into(),
            key: "a.zip".into(),
        };
        let inside = Location::Archive {
            file: Arc::new(s3.clone()),
            inner: "x/b.zip".into(),
        };
        for at in [&s3, &inside] {
            assert!(Zone::of(at, ZonePolicy::None).is_none());
            let zone = Zone::of(at, ZonePolicy::Risky).unwrap();
            assert!(zone.applies_to("a.exe") && !zone.applies_to("a.jpg"));
            let zone = Zone::of(at, ZonePolicy::default()).unwrap();
            assert!(zone.applies_to("a.exe") && zone.applies_to("a.jpg"));
        }
        let temp = tempfile::tempdir().unwrap();
        let file = LocalPath::from_path(&temp.path().join("a.zip")).unwrap();
        std::fs::write(file.to_path_buf(), "").unwrap();
        let local = Location::Local(file.clone());
        assert!(Zone::of(&local, ZonePolicy::All).is_none());
        // Only Windows can keep marks.
        if ZoneMark::internet().write(&file).is_ok() {
            assert!(Zone::of(&local, ZonePolicy::All).is_some());
        }
    }
}
