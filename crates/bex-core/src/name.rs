//! File names.

use std::{borrow::Cow, ffi::OsStr, fmt};

use smallvec::SmallVec;

use crate::wtf8;

/// One file name, not a path.
///
/// Stored as WTF-8, never as `String`: a Windows name may hold an unpaired surrogate, which has no UTF-8 form.
/// Converting from UTF-16 and back is exact. Names of up to 40 bytes need no allocation.
///
/// Comparing two names with `==` or `<` compares bytes. For the order people expect use a
/// [`SortKeyer`](crate::sort::SortKeyer), and to ask whether Windows would call two names the same file use
/// [`NameRef::eq_ignore_case`].
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Name(SmallVec<[u8; 40]>);

/// A borrowed [`Name`]. Copy it freely.
///
/// All read-only operations on names live here; get one from a `Name` with [`Name::as_ref`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NameRef<'a>(&'a [u8]);

impl Name {
    /// The name of a file from Windows, without a terminating zero.
    pub fn from_utf16(units: &[u16]) -> Self {
        let mut bytes = SmallVec::new();
        wtf8::push_utf16(units, &mut bytes);
        Self(bytes)
    }

    /// WTF-8 bytes, such as [`NameRef::as_bytes`] returns. `None` if they are not well-formed.
    pub fn from_wtf8(bytes: &[u8]) -> Option<Self> {
        wtf8::is_valid(bytes).then(|| Self(SmallVec::from_slice(bytes)))
    }

    /// A name from the standard library. Exact on Windows. On other systems, bytes that are not text become U+FFFD.
    pub fn from_os(name: &OsStr) -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::from_utf16(&name.encode_wide().collect::<SmallVec<[u16; 64]>>())
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::ffi::OsStrExt;
            Self(SmallVec::from_slice(&wtf8::sanitize(name.as_bytes())))
        }
    }

    /// The same name, borrowed.
    #[allow(clippy::should_implement_trait)] // the trait can only return a real reference, not a `NameRef`
    pub fn as_ref(&self) -> NameRef<'_> {
        NameRef(&self.0)
    }

    /// The WTF-8 bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The name as text for people. See [`NameRef::display`].
    pub fn display(&self) -> Cow<'_, str> {
        self.as_ref().display()
    }
}

impl<'a> NameRef<'a> {
    /// Wraps text, which is always valid.
    pub fn new(name: &'a str) -> Self {
        Self(name.as_bytes())
    }

    /// WTF-8 bytes from a buffer that holds many names. `None` if they are not well-formed.
    pub fn from_wtf8(bytes: &'a [u8]) -> Option<Self> {
        wtf8::is_valid(bytes).then_some(Self(bytes))
    }

    /// Bytes that came out of a `Name` and are known to be well-formed.
    pub(crate) fn from_bytes(bytes: &'a [u8]) -> Self {
        debug_assert!(wtf8::is_valid(bytes));
        Self(bytes)
    }

    /// The WTF-8 bytes.
    pub fn as_bytes(self) -> &'a [u8] {
        self.0
    }

    /// An owned copy.
    pub fn to_name(self) -> Name {
        Name(SmallVec::from_slice(self.0))
    }

    /// The name as text for people, with U+FFFD in place of each unpaired surrogate.
    ///
    /// Borrows, and so costs nothing, for every name that is valid Unicode. Never turn the result back into a path:
    /// for the odd name that needed a replacement it would point at a different file.
    pub fn display(self) -> Cow<'a, str> {
        wtf8::to_lossy(self.0)
    }

    /// The name as text if it is valid Unicode, otherwise `None`.
    pub fn to_str(self) -> Option<&'a str> {
        std::str::from_utf8(self.0).ok()
    }

    /// The name as Windows wants it, without a terminating zero.
    pub fn to_utf16(self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.0.len());
        wtf8::push_units(self.0, &mut out);
        out
    }

    /// Appends the UTF-16 units to a buffer that is reused between names.
    pub fn push_utf16(self, out: &mut impl Extend<u16>) {
        wtf8::push_units(self.0, out);
    }

    /// Length in UTF-16 units. Windows allows 255 of them in a name.
    pub fn utf16_len(self) -> usize {
        wtf8::utf16_len(self.0)
    }

    /// Whether the name is empty.
    pub fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// Whether NTFS takes both for the same name, by the table it keeps for that.
    ///
    /// Use it to find an item again. To learn whether a name is free, create the file and look for
    /// [`AlreadyExists`](crate::error::ErrorKind::AlreadyExists): other file systems have other tables, and a folder
    /// can be set to tell `a` from `A`.
    pub fn eq_ignore_case(self, other: NameRef<'_>) -> bool {
        wtf8::eq_ignore_case(self.0, other.0)
    }

    /// The same for all names that [`eq_ignore_case`](Self::eq_ignore_case) takes for one, and different for others. For
    /// looking up thousands of names in a map.
    pub fn case_key(self) -> Name {
        Name(SmallVec::from_vec(wtf8::upcased(self.0)))
    }

    /// The extension that decides the file's type, without the dot and in its original case. Empty if there is none.
    ///
    /// Follows Windows' `PathFindExtension`: `.gitignore` is all extension, `archive.tar.gz` gives `gz`, and a dot
    /// followed by a space later on does not count, so `v1. final` has none. For the part of the name that renaming
    /// should select, use [`split_for_rename`](Self::split_for_rename).
    pub fn extension(self) -> &'a [u8] {
        match self.0.iter().rposition(|&b| b == b'.' || b == b' ') {
            Some(at) if self.0[at] == b'.' => &self.0[at + 1..],
            _ => &[],
        }
    }

    /// Splits into the part that renaming selects and the rest, which starts with the dot.
    ///
    /// `report.pdf` gives `report` and `.pdf`. A name that is all extension, such as `.gitignore`, is one part.
    pub fn split_for_rename(self) -> (NameRef<'a>, NameRef<'a>) {
        let ext = self.extension().len();
        let stem = self.0.len() - if ext == 0 { 0 } else { ext + 1 };
        let at = if stem == 0 { self.0.len() } else { stem };
        (NameRef(&self.0[..at]), NameRef(&self.0[at..]))
    }

    /// Whether the name looks like an archive Bex can browse as a folder. Looks at the name only.
    ///
    /// `.rar`, `.cab` and `.iso` are not here until `bex-archive` reads them: Windows opens those, and does so only if
    /// Bex leaves them to it.
    pub fn is_archive(self) -> bool {
        const ARCHIVES: [&[u8]; 11] = [
            b".zip",
            b".7z",
            b".tar",
            b".tar.gz",
            b".tgz",
            b".tar.bz2",
            b".tbz2",
            b".tar.xz",
            b".txz",
            b".tar.zst",
            b".tzst",
        ];
        ARCHIVES.iter().any(|ext| {
            self.0.len() > ext.len() && self.0[self.0.len() - ext.len()..].eq_ignore_ascii_case(ext)
        })
    }
}

/// Why Windows would refuse a name, or silently change it. See [`NameRef::problem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameProblem {
    /// Nothing, or only dots and spaces.
    Empty,
    /// One of `\ / : * ? " < > |` or a control character.
    BadCharacter,
    /// Win32 drops a dot or a space at the end without saying so.
    TrailingDotOrSpace,
    /// More than 255 UTF-16 units.
    TooLong,
    /// A device: `CON`, `NUL`, `COM1` and so on, also with an extension.
    Reserved,
}

impl NameRef<'_> {
    /// Checks a name someone wants to give a file. `None` means it is fine.
    ///
    /// Files with such names do exist, made by other systems or through `\\?\` paths. Bex shows, opens and deletes
    /// them. This is for new names only.
    pub fn problem(self) -> Option<NameProblem> {
        if self.0.iter().all(|b| b". ".contains(b)) {
            Some(NameProblem::Empty)
        } else if self
            .0
            .iter()
            .any(|&b| b < 0x20 || br#"\/:*?"<>|"#.contains(&b))
        {
            Some(NameProblem::BadCharacter)
        } else if self.0.ends_with(b".") || self.0.ends_with(b" ") {
            Some(NameProblem::TrailingDotOrSpace)
        } else if self.utf16_len() > 255 {
            Some(NameProblem::TooLong)
        } else {
            self.is_reserved().then_some(NameProblem::Reserved)
        }
    }

    /// Whether plain Win32 paths take this name for a device, such as `CON` or `nul.txt`.
    pub fn is_reserved(self) -> bool {
        let stem = self
            .0
            .split(|&b| b == b'.')
            .next()
            .unwrap_or_default()
            .trim_ascii_end();
        let device = |names: &[&str]| {
            names
                .iter()
                .any(|n| stem.eq_ignore_ascii_case(n.as_bytes()))
        };
        // Windows counts the superscript digits as digits too.
        let port = matches!(stem, [a, b, c, digit @ ..]
            if (device_prefix([*a, *b, *c])) && matches!(digit, [b'0'..=b'9'] | [0xC2, 0xB9 | 0xB2 | 0xB3]));
        device(&["CON", "PRN", "AUX", "NUL"]) || port
    }
}

impl NameRef<'_> {
    /// The nearest name that Windows accepts: for unpacking archives and downloading objects, whose names follow other
    /// rules. The same name if it is fine already, that is if [`problem`](Self::problem) finds nothing.
    ///
    /// - Characters Windows refuses become `_`. That includes separators, so the result is always one name, and the
    ///   colon, which would write to an alternate stream.
    /// - A dot or space at the end becomes `_`: `..` gives `._`, which leads nowhere.
    /// - `CON`, `nul.txt` and so on get a `_` in front.
    /// - Names over 255 UTF-16 units are cut, and keep their extension.
    ///
    /// Two names can become the same one. Create files with `replace: false`, and use another name on `AlreadyExists`.
    pub fn to_windows(self) -> Name {
        if self.problem().is_none() {
            return self.to_name();
        }
        let bad = |b: u8| b < 0x20 || br#"\/:*?"<>|"#.contains(&b);
        let mut out: SmallVec<[u8; 40]> = self
            .0
            .iter()
            .map(|&b| if bad(b) { b'_' } else { b })
            .collect();
        if wtf8::utf16_len(&out) > 255 {
            let name = NameRef(&out);
            // An "extension" that is longer than this is a sentence with a dot in it.
            let (stem, ext) = match name.split_for_rename() {
                (stem, ext) if ext.utf16_len() <= 32 => (stem, ext),
                _ => (name, NameRef(b"")),
            };
            let stem = wtf8::cut(stem.0, 255 - ext.utf16_len());
            out = SmallVec::from_vec([stem, ext.0].concat());
        }
        if let Some(last) = out.last_mut()
            && b". ".contains(last)
        {
            *last = b'_';
        }
        if out.is_empty() || NameRef(&out).is_reserved() {
            out.insert(0, b'_');
        }
        Name(out)
    }

    /// The path of an archive's entry as names for folders and a file below the place it is unpacked to: each made
    /// with [`to_windows`](Self::to_windows).
    ///
    /// Drive letters and separators at the start are dropped, `\` separates like `/` does, and `.` is skipped. `None`
    /// for a path with `..` in it: leave the entry out and say so. An empty list is the top itself, as in `./`.
    ///
    /// Not for S3 keys, where `\` is an ordinary character: use [`to_windows`](Self::to_windows) on each part.
    pub fn to_windows_path(self) -> Option<Vec<Name>> {
        let path = match self.0 {
            [letter, b':', rest @ ..] if letter.is_ascii_alphabetic() => rest,
            path => path,
        };
        path.split(|b| b"/\\".contains(b))
            .filter(|part| !matches!(*part, b"" | b"."))
            .map(|part| (part != b"..").then(|| NameRef(part).to_windows()))
            .collect()
    }
}

fn device_prefix(prefix: [u8; 3]) -> bool {
    prefix.eq_ignore_ascii_case(b"COM") || prefix.eq_ignore_ascii_case(b"LPT")
}

impl From<&str> for Name {
    fn from(name: &str) -> Self {
        Self(SmallVec::from_slice(name.as_bytes()))
    }
}

impl From<String> for Name {
    fn from(name: String) -> Self {
        Self::from(name.as_str())
    }
}

impl<'a> From<&'a Name> for NameRef<'a> {
    fn from(name: &'a Name) -> Self {
        name.as_ref()
    }
}

impl<'a> From<&'a str> for NameRef<'a> {
    fn from(name: &'a str) -> Self {
        NameRef::new(name)
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.display(), f)
    }
}

impl fmt::Debug for NameRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.display(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_small() {
        assert_eq!(size_of::<Name>(), 48);
        assert!(
            !Name::from("a name that fits in forty bytes.txt")
                .0
                .spilled()
        );
    }

    #[test]
    fn extensions() {
        let ext =
            |s: &'static str| String::from_utf8_lossy(NameRef::new(s).extension()).into_owned();
        assert_eq!(ext("report.PDF"), "PDF");
        assert_eq!(ext("archive.tar.gz"), "gz");
        assert_eq!(ext(".gitignore"), "gitignore");
        assert_eq!(ext("Makefile"), "");
        assert_eq!(ext("ends with dot."), "");
        assert_eq!(ext("v1. final"), "");
        assert_eq!(ext("File 2 (copy).txt"), "txt");
        assert_eq!(ext(""), "");
    }

    #[test]
    fn rename_parts() {
        let split = |s: &'static str| {
            let (a, b) = NameRef::new(s).split_for_rename();
            (a.display().into_owned(), b.display().into_owned())
        };
        assert_eq!(split("report.pdf"), ("report".into(), ".pdf".into()));
        assert_eq!(
            split("archive.tar.gz"),
            ("archive.tar".into(), ".gz".into())
        );
        assert_eq!(split(".gitignore"), (".gitignore".into(), "".into()));
        assert_eq!(split("Makefile"), ("Makefile".into(), "".into()));
        assert_eq!(split("dot."), ("dot.".into(), "".into()));
    }

    #[test]
    fn archives_by_name() {
        assert!(NameRef::new("a.ZIP").is_archive());
        assert!(NameRef::new("route-engine-2.1.tar.zst").is_archive());
        assert!(!NameRef::new(".zip").is_archive());
        assert!(!NameRef::new("a.zip.crdownload").is_archive());
        assert!(!NameRef::new("notes.gz").is_archive());
        // Bex can't read these, so Windows gets them.
        for theirs in ["setup.iso", "backup.rar", "driver.CAB"] {
            assert!(!NameRef::new(theirs).is_archive());
        }
    }

    #[test]
    fn names_windows_refuses() {
        let problem = |s: &str| NameRef::new(s).problem();
        assert_eq!(problem("report (2).pdf"), None);
        assert_eq!(problem("חשבונית.pdf"), None);
        assert_eq!(problem(".gitignore"), None);
        assert_eq!(problem("console.log"), None);
        assert_eq!(problem("COM10"), None);
        assert_eq!(problem(""), Some(NameProblem::Empty));
        assert_eq!(problem(" .."), Some(NameProblem::Empty));
        assert_eq!(problem("a:b"), Some(NameProblem::BadCharacter));
        assert_eq!(problem("a\tb"), Some(NameProblem::BadCharacter));
        assert_eq!(problem("a."), Some(NameProblem::TrailingDotOrSpace));
        assert_eq!(problem(&"é".repeat(255)), None);
        assert_eq!(problem(&"é".repeat(256)), Some(NameProblem::TooLong));
        for name in ["CON", "nul.txt", "aux .log", "com1", "LPT\u{b2}.x"] {
            assert_eq!(problem(name), Some(NameProblem::Reserved), "{name}");
        }
    }

    #[test]
    fn names_from_elsewhere_become_names_windows_takes() {
        let long = "x".repeat(300);
        for (from, to) in [
            // terminal-s3.md, `local_name`
            ("ok.txt", "ok.txt"),
            ("..", "._"),
            ("a:b?.txt", "a_b_.txt"),
            ("NUL.txt", "_NUL.txt"),
            ("com1", "_com1"),
            ("COM10", "COM10"),
            ("x.", "x_"),
            ("", "_"),
            ("a\\b", "a_b"),
            // engines.md, section 4
            ("a/b", "a_b"),
            ("name:stream", "name_stream"),
            ("x ", "x_"),
            ("tab\there", "tab_here"),
            ("aux .log", "_aux .log"),
            (&format!("{long}.txt"), &format!("{}.txt", &long[..251])),
            (&"é".repeat(256), &"é".repeat(255)),
            (&format!("{}😀", "é".repeat(254)), &"é".repeat(254)), // not half of a pair
            (&format!("a. {long}"), &format!("a. {}", &long[..252])),
        ] {
            let name = NameRef::new(from).to_windows();
            assert_eq!(name.display(), to, "{from:?}");
            assert_eq!(name.as_ref().problem(), None, "{from:?}");
            assert_eq!(name.as_ref().to_windows(), name);
        }
        let odd = Name::from_utf16(&[0xD800, b':' as u16]);
        assert_eq!(
            odd.as_ref().to_windows().as_ref().to_utf16(),
            [0xD800, b'_' as u16]
        );
    }

    #[test]
    fn archive_paths_stay_below_their_folder() {
        let path = |s: &str| {
            let parts = NameRef::new(s).to_windows_path()?;
            let text: Vec<_> = parts.iter().map(Name::display).collect();
            Some(text.join("|"))
        };
        for (from, to) in [
            ("a/b/c.txt", "a|b|c.txt"),
            ("a\\b.txt", "a|b.txt"),
            ("/etc/passwd", "etc|passwd"),
            ("C:\\Windows\\x.dll", "Windows|x.dll"),
            ("c:x", "x"),
            ("\\\\server\\share\\x", "server|share|x"),
            ("./a//b/", "a|b"),
            ("a/x:y/NUL", "a|x_y|_NUL"),
            ("...", ".._"),
            ("./", ""),
        ] {
            assert_eq!(path(from).as_deref(), Some(to), "{from:?}");
        }
        for bad in ["..", "../x", "a/../../x", "a\\..\\x", "C:..\\x"] {
            assert_eq!(path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_key_for_names_that_windows_takes_for_one() {
        for (a, b) in [
            ("Report.PDF", "report.pdf"),
            ("ÄÖÜ", "äöü"),
            ("a", "b"),
            ("straße", "STRASSE"),
        ] {
            let (a, b) = (NameRef::new(a), NameRef::new(b));
            assert_eq!(a.case_key() == b.case_key(), a.eq_ignore_case(b));
        }
        assert_eq!(NameRef::new("a").case_key(), NameRef::new("A").case_key());
    }

    #[test]
    fn a_lone_surrogate_is_kept_and_shown() {
        let units = [b'a' as u16, 0xDC80, b'b' as u16];
        let name = Name::from_utf16(&units);
        assert_eq!(name.as_ref().to_utf16(), units);
        assert_eq!(name.display(), "a\u{FFFD}b");
        assert_eq!(name.as_ref().to_str(), None);
        assert_eq!(name.as_ref().utf16_len(), 3);
        assert_eq!(Name::from_wtf8(name.as_bytes()), Some(name));
        assert_eq!(Name::from_wtf8(b"\xFF"), None);
    }
}
