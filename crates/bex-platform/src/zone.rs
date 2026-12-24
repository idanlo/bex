//! The mark on files that came from somewhere else (windows-shell.md, section 3).

use std::{
    fs, io,
    io::{Read, Write},
};

use bex_core::{
    error::{Error, Result},
    path::LocalPath,
};

/// Where a file came from, as the browser that downloaded it noted it. Windows warns before such a program starts, and
/// Office opens such a document without its macros.
///
/// It lies beside the content in the stream `Zone.Identifier`. Copying with `FastOps` keeps it. **Whoever makes new
/// files out of a marked one has to pass it on**: files from a marked archive without it would get past those warnings.
/// Files from S3 are from the internet too: give them [`ZoneMark::internet`].
///
/// All methods block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneMark(Vec<u8>);

/// Real ones have a few hundred bytes: the zone, and the addresses of the file and of the page with the link.
const LONGEST: u64 = 64 * 1024;

impl ZoneMark {
    /// "From the internet", without saying from where.
    pub fn internet() -> Self {
        Self(b"[ZoneTransfer]\r\nZoneId=3\r\n".to_vec())
    }

    /// The mark of a file. `None` if it has none, or if its disk can't keep any.
    pub fn read(file: &LocalPath) -> Result<Option<Self>> {
        let Some(stream) = stream(file) else {
            return Ok(None);
        };
        let mut mark = Vec::new();
        let read = fs::File::open(stream).and_then(|s| s.take(LONGEST).read_to_end(&mut mark));
        match read {
            Ok(_) => Ok(Some(Self(mark))),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Marks a file. `Unsupported` if its disk can't keep marks, as on most USB sticks.
    pub fn write(&self, file: &LocalPath) -> Result<()> {
        let stream = stream(file).ok_or_else(Error::unsupported)?;
        // Not created if it is missing: that would make an empty file of the same name.
        fs::symlink_metadata(file.to_path_buf())?;
        let written = fs::File::create(stream).and_then(|mut s| s.write_all(&self.0));
        written.map_err(|e| match e.raw_os_error() {
            Some(NO_STREAMS) => Error::unsupported(),
            _ => e.into(),
        })
    }

    /// Takes the mark away: "Unblock" in the properties. Fine if there is none.
    pub fn remove(file: &LocalPath) -> Result<()> {
        match stream(file).map(fs::remove_file) {
            Some(Err(e)) if !is_missing(&e) => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Whether Windows is careful with the file: it is from the internet, or from a site that is not trusted.
    pub fn is_blocked(&self) -> bool {
        let text = String::from_utf8_lossy(&self.0);
        let zone = text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.trim().eq_ignore_ascii_case("ZoneId").then_some(value)
        });
        zone.and_then(|zone| zone.trim().parse::<u32>().ok())
            .is_some_and(|zone| zone >= 3)
    }
}

/// What a file system without streams says: `ERROR_INVALID_NAME`, because of the colon.
const NO_STREAMS: i32 = 123;

fn is_missing(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(NO_STREAMS)
}

/// The stream of a file. `None` where there are no streams.
fn stream(file: &LocalPath) -> Option<std::path::PathBuf> {
    cfg!(windows).then(|| {
        let mut path = file.to_path_buf().into_os_string();
        path.push(":Zone.Identifier");
        path.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        let mark = |text: &str| ZoneMark(text.as_bytes().to_vec());
        assert!(ZoneMark::internet().is_blocked());
        assert!(mark("[ZoneTransfer]\r\nZoneId=4\r\nHostUrl=https://x/?ZoneId=0\r\n").is_blocked());
        assert!(mark("[ZoneTransfer]\nzoneid = 3").is_blocked());
        for harmless in ["", "[ZoneTransfer]\r\nZoneId=1", "ZoneId=x", "HostUrl=3"] {
            assert!(!mark(harmless).is_blocked(), "{harmless}");
        }
    }

    #[test]
    fn marking_and_unblocking() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.exe");
        fs::write(&file, "content").unwrap();
        let path = LocalPath::from_path(&file).unwrap();
        assert_eq!(ZoneMark::read(&path).unwrap(), None);
        ZoneMark::remove(&path).unwrap();
        let written = ZoneMark::internet().write(&path);
        if cfg!(windows) {
            written.unwrap();
            assert_eq!(ZoneMark::read(&path).unwrap(), Some(ZoneMark::internet()));
            ZoneMark::remove(&path).unwrap();
            // A file that isn't there gets no mark, and doesn't appear because of it.
            let missing = LocalPath::from_path(&temp.path().join("nope")).unwrap();
            assert!(ZoneMark::internet().write(&missing).is_err());
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        } else {
            assert!(written.is_err());
        }
        assert_eq!(ZoneMark::read(&path).unwrap(), None);
        assert_eq!(fs::read(&file).unwrap(), b"content");
    }
}
