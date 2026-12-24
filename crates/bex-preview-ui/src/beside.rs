//! What lies beside a web page on the disk: the style sheets, pictures and fonts of a saved page or an exported report.
//!
//! A page can have what is in its own folder or below, and only for these three uses. It learns nothing from it: scripts
//! are off, and nothing it is given can leave the PC. `win::beside` hands it over.

use std::{fs, io::Read as _};

use bex_core::{Attrs, LocalPath, NameRef};
use bex_platform::ZoneMark;

/// No picture of a web page is larger.
const LARGEST: u64 = 32 << 20;
/// All together. A page can ask for the same file under any number of addresses.
const MOST: u64 = 256 << 20;

/// The folder of one page.
pub(crate) struct Beside {
    /// `None` when the page gets nothing.
    folder: Option<LocalPath>,
    left: u64,
}

impl Beside {
    /// Looks at where `page` came from: what was downloaded stands alone. Blocks.
    pub fn new(page: &LocalPath) -> Self {
        // When the mark can't be read, the page is taken for a marked one.
        let trusted = match ZoneMark::read(page) {
            Ok(mark) => !mark.is_some_and(|mark| mark.is_blocked()),
            Err(_) => false,
        };
        Self {
            folder: page.parent().filter(|_| trusted),
            left: MOST,
        }
    }

    /// Reads the file with these names below the folder. Blocks.
    pub fn read(&mut self, names: &[String]) -> Option<Vec<u8>> {
        let mut path = self.folder.clone()?;
        let mut size = None;
        for name in names {
            path = path.join(name.as_str())?;
            let info = fs::symlink_metadata(path.to_path_buf()).ok()?;
            // A link leads out of the folder, maybe to another computer.
            if info.file_type().is_symlink() || !attributes(&info).can_read_unasked() {
                return None;
            }
            size = info.is_file().then_some(info.len());
        }
        let size = size.filter(|size| *size <= LARGEST.min(self.left))?;
        let file = fs::File::open(path.to_path_buf()).ok()?;
        let mut bytes = Vec::with_capacity(size as usize);
        // It may be growing.
        file.take(size).read_to_end(&mut bytes).ok()?;
        self.left -= size;
        Some(bytes)
    }
}

fn attributes(info: &fs::Metadata) -> Attrs {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        Attrs::from_windows(info.file_attributes(), 0)
    }
    #[cfg(not(windows))]
    {
        let _ = info;
        Attrs::empty()
    }
}

/// The names of the folders and of the file in the rest of an address: `assets/photo%201.jpg?v=2`. `None` if one of them
/// can't be the name of something in a folder.
pub(crate) fn names(rest: &str) -> Option<Vec<String>> {
    let path = rest.split(['?', '#']).next()?;
    path.split('/').map(name).collect()
}

fn name(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let (digits, after) = rest.split_at_checked(2)?;
        let digit = |at: usize| char::from(digits[at]).to_digit(16);
        bytes.push((digit(0)? * 16 + digit(1)?) as u8);
        rest = after;
    }
    let name = String::from_utf8(bytes).ok()?;
    // Also "..", a colon, which would name a stream of a file, and what Windows takes for a device.
    NameRef::from(name.as_str())
        .problem()
        .is_none()
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_become_names() {
        let of = |rest| names(rest).map(|names| names.join("|"));
        assert_eq!(of("assets/style.css").unwrap(), "assets|style.css");
        assert_eq!(
            of("My%20report_files/%D7%A9.png?v=2#x").unwrap(),
            "My report_files|\u{5e9}.png"
        );
        for refused in [
            "",
            "assets/",
            "a//b",
            "a%2Fb",
            "a%5Cb",
            "a.css:stream",
            "C:/Windows/win.ini",
            "%00",
            "%",
            "%4",
            "%zz",
            "%ff",
            "%+1",
            "a/../b",
            "nul.css",
        ] {
            assert_eq!(of(refused), None, "{refused}");
        }
    }

    #[test]
    fn only_what_is_in_the_folder_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir_all(root.join("site/assets")).unwrap();
        fs::write(root.join("secret.css"), "outside").unwrap();
        fs::write(root.join("site/index.html"), "page").unwrap();
        fs::write(root.join("site/assets/style.css"), "body{}").unwrap();
        let page = LocalPath::from_path(&root.join("site/index.html")).unwrap();
        let mut beside = Beside::new(&page);
        let mut read = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
            beside.read(&names)
        };
        assert_eq!(read(&["assets", "style.css"]).unwrap(), b"body{}");
        assert_eq!(read(&["assets"]), None);
        assert_eq!(read(&["missing.css"]), None);
        assert_eq!(read(&["..", "secret.css"]), None);
        assert_eq!(read(&["."]), None);
        assert_eq!(read(&[]), None);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root, root.join("site/out")).unwrap();
            let names = ["out", "secret.css"].map(str::to_owned);
            assert_eq!(Beside::new(&page).read(&names), None);
        }
    }

    #[test]
    fn a_page_gets_no_more_than_its_share() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.png"), [0; 100]).unwrap();
        let page = LocalPath::from_path(&folder.path().join("a.html")).unwrap();
        let mut beside = Beside::new(&page);
        beside.left = 250;
        let names = ["a.png".to_owned()];
        let given = (0..5).filter(|_| beside.read(&names).is_some()).count();
        assert_eq!(given, 2);
    }
}
