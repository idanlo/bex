//! Paths on disks and shares.

use std::{borrow::Cow, fmt, path::Path, path::PathBuf, sync::Arc};

use crate::{
    name::{Name, NameRef},
    wtf8,
};

/// An absolute path on a disk or a share. Cheap to clone.
///
/// The rules are Windows' rules, written as plain string logic, so they behave and are tested the same everywhere:
///
/// - Forms: `C:\`, `C:\Users\me`, `\\server`, `\\server\share`, `\\server\share\x` and `\\?\Volume{…}\x`.
/// - The `\\?\` and `\\?\UNC\` prefixes are understood and removed. [`to_win32`](Self::to_win32) puts them back, so
///   every call Bex makes itself works with more than 260 characters and with names such as `aux` or `file.`.
/// - `/` counts as `\`, repeated separators as one, `.` and `..` are resolved, a separator at the end is dropped, and
///   the drive letter is upper case. Dropping happens on the way in, so equal paths are equal bytes.
/// - **Dots and spaces at the end of a name are kept.** Win32 would drop them, but files with such names exist, and
///   Bex has to be able to open what it lists. See [`without_trailing_dots`](Self::without_trailing_dots).
/// - Paths are WTF-8 like [`Name`]s, so unpaired surrogates survive.
///
/// `==` compares bytes. Use [`is_same`](Self::is_same) and [`is_inside`](Self::is_inside) to compare as NTFS does.
///
/// On macOS and Linux, paths such as `/Users/me` are accepted as well, so that tests and the fallback backend can use
/// real folders. On Windows they are not paths.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalPath(Arc<[u8]>);

/// What a path starts with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Root {
    /// `C:\`
    Drive,
    /// `\\server`: a list of shares, not a folder on a disk.
    Server,
    /// `\\server\share`
    Share,
    /// `\\?\Volume{guid}`: a volume without a letter.
    Volume,
    /// `/`, outside Windows only.
    Posix,
}

const VERBATIM: &[u8] = br"\\?\";

fn is_separator(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// Characters that can't be in a name, so text with them is not a path. The colon would name an alternate stream.
fn is_forbidden(b: u8) -> bool {
    b < 0x20 || b"<>\"|?*:".contains(&b)
}

impl LocalPath {
    /// Reads text a person typed. `None` if it is not an absolute path, or holds characters a path can't.
    ///
    /// The text is taken as it is. Trimming spaces and quotes around it is the address bar's job, see
    /// [`Location::parse`](crate::location::Location::parse).
    pub fn parse(text: &str) -> Option<Self> {
        Self::build(text.as_bytes(), true)
    }

    /// A path from a Windows API, without a terminating zero.
    pub fn from_utf16(units: &[u16]) -> Option<Self> {
        let mut bytes = Vec::with_capacity(units.len());
        wtf8::push_utf16(units, &mut bytes);
        Self::build(&bytes, false)
    }

    /// A path from the standard library. `None` if it is relative.
    pub fn from_path(path: &Path) -> Option<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::from_utf16(&path.as_os_str().encode_wide().collect::<Vec<_>>())
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::build(&wtf8::sanitize(path.as_os_str().as_bytes()), false)
        }
    }

    /// WTF-8 bytes from [`as_bytes`](Self::as_bytes), checked again.
    pub fn from_wtf8(bytes: &[u8]) -> Option<Self> {
        if wtf8::is_valid(bytes) {
            Self::build(bytes, false)
        } else {
            None
        }
    }

    fn build(input: &[u8], typed: bool) -> Option<Self> {
        if input.contains(&0) {
            return None;
        }
        let two = input.len() >= 2 && is_separator(input[0]) && is_separator(input[1]);
        if cfg!(not(windows)) && input.first() == Some(&b'/') && input.get(1) != Some(&b'/') {
            return Self::normalize(b"/".to_vec(), input, b'/', false);
        }
        let verbatim =
            two && input.get(2) == Some(&b'?') && input.get(3).is_some_and(|&b| is_separator(b));
        let rest = if verbatim { &input[4..] } else { input };
        if let [letter, b':', tail @ ..] = rest
            && letter.is_ascii_alphabetic()
        {
            // `C:name` means "relative to the current folder of drive C", which Bex does not have.
            if tail.first().is_some_and(|&b| !is_separator(b)) {
                return None;
            }
            return Self::normalize(
                vec![letter.to_ascii_uppercase(), b':', b'\\'],
                tail,
                b'\\',
                typed,
            );
        }
        if verbatim {
            if rest.len() >= 4 && rest[..3].eq_ignore_ascii_case(b"UNC") && is_separator(rest[3]) {
                return Self::build_unc(&rest[4..], typed);
            }
            if !rest
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"Volume{"))
            {
                return None;
            }
            let end = rest
                .iter()
                .position(|&b| is_separator(b))
                .unwrap_or(rest.len());
            return Self::normalize(
                [VERBATIM, &rest[..end]].concat(),
                &rest[end..],
                b'\\',
                typed,
            );
        }
        if two {
            Self::build_unc(&input[2..], typed)
        } else {
            None
        }
    }

    fn build_unc(rest: &[u8], typed: bool) -> Option<Self> {
        let mut parts = rest.splitn(3, |&b| is_separator(b));
        let server = parts.next().unwrap_or_default();
        // `\\.\` leads to devices, and `\\?\` was handled before.
        if server.is_empty()
            || server == b"."
            || server == b"?"
            || (typed && server.iter().copied().any(is_forbidden))
        {
            return None;
        }
        let mut root = [br"\\", server].concat();
        match parts.next().unwrap_or_default() {
            b"" => {
                return parts
                    .next()
                    .is_none_or(|p| p.iter().all(|&b| is_separator(b)))
                    .then(|| Self(root.into()));
            }
            b"." | b".." => return None,
            share if typed && share.iter().copied().any(is_forbidden) => return None,
            share => {
                root.push(b'\\');
                root.extend_from_slice(share);
            }
        }
        Self::normalize(root, parts.next().unwrap_or_default(), b'\\', typed)
    }

    /// Appends the parts of `rest` to `root`, resolving `.` and `..`. A `..` at the root stays there.
    fn normalize(mut out: Vec<u8>, rest: &[u8], separator: u8, typed: bool) -> Option<Self> {
        let mut starts = Vec::new();
        for part in rest.split(|&b| b == separator || (separator == b'\\' && b == b'/')) {
            match part {
                b"" | b"." => {}
                b".." => {
                    if let Some(at) = starts.pop() {
                        out.truncate(at);
                    }
                }
                _ if typed && separator == b'\\' && part.iter().copied().any(is_forbidden) => {
                    return None;
                }
                _ => {
                    starts.push(out.len());
                    if out.last() != Some(&separator) {
                        out.push(separator);
                    }
                    out.extend_from_slice(part);
                }
            }
        }
        Some(Self(out.into()))
    }

    /// What the path starts with, and how many bytes that takes.
    fn root_part(&self) -> (Root, usize) {
        let b = &*self.0;
        let end_of_part = |from: usize| {
            b[from..]
                .iter()
                .position(|&c| c == b'\\')
                .map_or(b.len(), |p| from + p)
        };
        if b.first() == Some(&b'/') {
            (Root::Posix, 1)
        } else if b.starts_with(VERBATIM) {
            (Root::Volume, end_of_part(4))
        } else if b.starts_with(br"\\") {
            let server = end_of_part(2);
            if server == b.len() {
                (Root::Server, server)
            } else {
                (Root::Share, end_of_part(server + 1))
            }
        } else {
            (Root::Drive, 3)
        }
    }

    fn separator(&self) -> u8 {
        if self.0.first() == Some(&b'/') {
            b'/'
        } else {
            b'\\'
        }
    }

    /// The WTF-8 bytes of the plain form, without `\\?\`.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The path as text for people, with U+FFFD for unpaired surrogates. Borrows for everything else.
    pub fn display(&self) -> Cow<'_, str> {
        wtf8::to_lossy(&self.0)
    }

    /// The last part of the path. `None` at a root.
    pub fn file_name(&self) -> Option<NameRef<'_>> {
        self.components().next_back()
    }

    /// The names below the root, from the top down.
    pub fn components(&self) -> impl DoubleEndedIterator<Item = NameRef<'_>> {
        let separator = self.separator();
        let below = &self.0[self.root_part().1..];
        below
            .split(move |&b| b == separator)
            .filter(|p| !p.is_empty())
            .map(NameRef::from_bytes)
    }

    /// The folder this is in. `None` for a drive, a volume, a server and `/`. The parent of a share is its server.
    pub fn parent(&self) -> Option<LocalPath> {
        let (root, len) = self.root_part();
        if self.0.len() == len {
            let server = self.0.get(2..)?.iter().position(|&b| b == b'\\')? + 2;
            return (root == Root::Share).then(|| Self(self.0[..server].into()));
        }
        let cut = self.0.iter().rposition(|&b| b == self.separator())?;
        Some(Self(self.0[..cut.max(len)].into()))
    }

    /// The path of something in this folder.
    ///
    /// `None` if the name could lead anywhere else: empty, `.`, `..`, or with a separator in it. Names from a listing
    /// never are, names from archives and object keys can be.
    pub fn join<'a>(&self, name: impl Into<NameRef<'a>>) -> Option<LocalPath> {
        let name = name.into().as_bytes();
        let separator = self.separator();
        if matches!(name, b"" | b"." | b"..")
            || name
                .iter()
                .any(|&b| b == separator || b == 0 || (separator == b'\\' && b == b'/'))
        {
            return None;
        }
        let mut out = Vec::with_capacity(self.0.len() + 1 + name.len());
        out.extend_from_slice(&self.0);
        if out.last() != Some(&separator) {
            out.push(separator);
        }
        out.extend_from_slice(name);
        Some(Self(out.into()))
    }

    /// Reads typed text the way a command prompt in this folder would: `releases`, `..\x` and `\Windows` start here,
    /// an absolute path replaces this one.
    pub fn resolve(&self, text: &str) -> Option<LocalPath> {
        if let Some(path) = Self::parse(text) {
            return Some(path);
        }
        let bytes = text.as_bytes();
        let from_root = bytes.first().is_some_and(|&b| is_separator(b));
        if text.is_empty() || (from_root && bytes.get(1).is_some_and(|&b| is_separator(b))) {
            return None;
        }
        let base = if from_root {
            &self.0[..self.root_part().1]
        } else {
            &self.0[..]
        };
        let (_, root_len) = self.root_part();
        let whole = [&base[root_len..], &[self.separator()], bytes].concat();
        let typed = if self.separator() == b'\\' {
            bytes.iter().copied().any(is_forbidden)
        } else {
            false
        };
        if typed {
            return None;
        }
        Self::normalize(base[..root_len].to_vec(), &whole, self.separator(), false)
    }

    /// The drive, share or volume the path is on. For a server, the server.
    pub fn root(&self) -> LocalPath {
        Self(self.0[..self.root_part().1].into())
    }

    /// Whether this is a drive, a share, a volume, a server or `/`, and not a folder in one.
    pub fn is_root(&self) -> bool {
        self.root_part().1 == self.0.len()
    }

    /// The drive letter, in upper case. `None` for shares and volumes without a letter.
    pub fn drive_letter(&self) -> Option<char> {
        (self.root_part().0 == Root::Drive).then(|| self.0[0] as char)
    }

    /// Whether this is `\\server` and nothing more: a list of shares, not a folder.
    pub fn is_server(&self) -> bool {
        self.root_part().0 == Root::Server
    }

    /// Whether the path names a server. A share mapped to a drive letter does not: only Windows knows about that one.
    pub fn is_unc(&self) -> bool {
        matches!(self.root_part().0, Root::Server | Root::Share)
    }

    /// The server's name for `\\server\share\x`.
    pub fn server(&self) -> Option<NameRef<'_>> {
        if !self.is_unc() {
            return None;
        }
        let end = self.0[2..]
            .iter()
            .position(|&b| b == b'\\')
            .map_or(self.0.len(), |p| p + 2);
        Some(NameRef::from_bytes(&self.0[2..end]))
    }

    /// The share's name for `\\server\share\x`.
    pub fn share(&self) -> Option<NameRef<'_>> {
        let (root, len) = self.root_part();
        (root == Root::Share).then(|| {
            NameRef::from_bytes(&self.0[3 + self.server().map_or(0, |s| s.as_bytes().len())..len])
        })
    }

    /// Whether NTFS would call both the same path.
    pub fn is_same(&self, other: &LocalPath) -> bool {
        wtf8::eq_ignore_case(&self.0, &other.0)
    }

    /// Whether this is `folder` itself or anything below it, ignoring case.
    pub fn is_inside(&self, folder: &LocalPath) -> bool {
        let (path, folder) = (wtf8::upcased(&self.0), wtf8::upcased(&folder.0));
        path.strip_prefix(&*folder).is_some_and(|rest| {
            rest.is_empty() || rest[0] == self.separator() || folder.ends_with(&[self.separator()])
        })
    }

    /// Length in UTF-16 units, as Windows counts.
    pub fn utf16_len(&self) -> usize {
        wtf8::utf16_len(&self.0)
    }

    /// The path as Win32 would have read it: without dots and spaces at the end of names.
    ///
    /// Someone who types `C:\Windows.` means `C:\Windows`. Try the exact path first, and this one when it isn't there.
    pub fn without_trailing_dots(&self) -> LocalPath {
        let mut out = self.root();
        for name in self.components() {
            let end = name
                .as_bytes()
                .iter()
                .rposition(|b| !b". ".contains(b))
                .map_or(0, |p| p + 1);
            let short = if end == 0 {
                name
            } else {
                NameRef::from_bytes(&name.as_bytes()[..end])
            };
            out = out.join(short).unwrap_or(out);
        }
        out
    }

    /// The form to hand to every Win32 file call Bex makes: `\\?\C:\…` or `\\?\UNC\server\share\…`, UTF-16 with a
    /// terminating zero. Lifts the 260-character limit and opens names Win32 would change.
    pub fn to_win32(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.0.len() + 10);
        wtf8::push_units(&self.verbatim(), &mut out);
        out.push(0);
        out
    }

    /// The form to hand to shell functions, which reject `\\?\`: UTF-16 with a terminating zero.
    ///
    /// They can't open everything. Check [`works_without_prefix`](Self::works_without_prefix) first.
    pub fn to_shell(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.0.len() + 1);
        wtf8::push_units(&self.0, &mut out);
        out.push(0);
        out
    }

    /// Whether programs that don't use `\\?\` can open this path: under 260 characters, and no name that Win32 would
    /// change or take for a device.
    pub fn works_without_prefix(&self) -> bool {
        let odd = |n: NameRef<'_>| {
            n.as_bytes().ends_with(b".") || n.as_bytes().ends_with(b" ") || n.is_reserved()
        };
        self.utf16_len() < 260 && !self.components().any(odd)
    }

    fn verbatim(&self) -> Vec<u8> {
        let (root, len) = self.root_part();
        let mut out = match root {
            Root::Drive => [VERBATIM, &self.0].concat(),
            Root::Share => [br"\\?\UNC\", &self.0[2..]].concat(),
            Root::Volume | Root::Server | Root::Posix => self.0.to_vec(),
        };
        // Without it, `\\?\Volume{…}` is the device and not its root folder.
        if self.0.len() == len && matches!(root, Root::Share | Root::Volume) {
            out.push(b'\\');
        }
        out
    }

    /// The path for the standard library, in the `\\?\` form on Windows.
    pub fn to_path_buf(&self) -> PathBuf {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let units = self.to_win32();
            std::ffi::OsString::from_wide(&units[..units.len() - 1]).into()
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(&self.0))
        }
    }

    /// The last part as an owned name. For a root, the root itself: `C:`, `share`, `server`.
    pub fn name_or_root(&self) -> Name {
        let (root, _) = self.root_part();
        let own = |n: Option<NameRef<'_>>| n.map(NameRef::to_name);
        own(self.file_name())
            .or_else(|| match root {
                Root::Share => own(self.share()),
                Root::Server => own(self.server()),
                _ => None,
            })
            .unwrap_or_else(|| {
                let end = if root == Root::Drive { 2 } else { self.0.len() };
                NameRef::from_bytes(&self.0[..end]).to_name()
            })
    }
}

/// Address-bar text. [`LocalPath::parse`] reads it back, except for unpaired surrogates.
impl fmt::Display for LocalPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())?;
        // Text fields trim spaces at the end. A separator after the space protects it and is dropped when read.
        if self.0.ends_with(b" ") {
            f.write_str(if self.separator() == b'/' { "/" } else { "\\" })
        } else {
            Ok(())
        }
    }
}

impl fmt::Debug for LocalPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.display(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn p(text: &str) -> LocalPath {
        LocalPath::parse(text).unwrap_or_else(|| panic!("{text} should be a path"))
    }

    fn wide(units: Vec<u16>) -> String {
        assert_eq!(units.last(), Some(&0));
        String::from_utf16(&units[..units.len() - 1]).unwrap()
    }

    #[test]
    fn spelling_is_made_uniform() {
        for (typed, clean) in [
            ("C:", r"C:\"),
            (r"c:\", r"C:\"),
            ("c:/", r"C:\"),
            (r"C:\Users\me\", r"C:\Users\me"),
            (r"C:\\Users\\\me", r"C:\Users\me"),
            ("C:/Users/me", r"C:\Users\me"),
            (r"C:\a\.\b\..\c", r"C:\a\c"),
            (r"C:\..\..\a", r"C:\a"),
            (r"C:\a\..", r"C:\"),
            (r"\\?\C:\Users\me", r"C:\Users\me"),
            (r"\\?\c:\", r"C:\"),
            (r"\\server\share", r"\\server\share"),
            (r"\\server\share\", r"\\server\share"),
            (r"\\server\share\x\..\..\..", r"\\server\share"),
            ("//server/share/x", r"\\server\share\x"),
            (r"\\?\UNC\server\share\x", r"\\server\share\x"),
            (r"\\?\unc\server\share", r"\\server\share"),
            (r"\\files01", r"\\files01"),
            (r"\\files01\", r"\\files01"),
            (r"\\?\Volume{1234-5}\a", r"\\?\Volume{1234-5}\a"),
            (r"\\?\Volume{1234-5}\", r"\\?\Volume{1234-5}"),
            // Kept: these are real, different files.
            (r"C:\x\file.", r"C:\x\file."),
            (r"C:\x\trailing space ", r"C:\x\trailing space "),
            (r"C:\x\...", r"C:\x\..."),
        ] {
            assert_eq!(p(typed).as_bytes(), clean.as_bytes(), "{typed}");
            assert_eq!(p(clean), p(typed), "reading the clean form again");
        }
    }

    #[test]
    fn not_paths() {
        for text in [
            "",
            "x",
            "C",
            "C:x",
            "notepad notes.txt",
            r"\x",
            r"\\",
            r"\\\server",
            r"\\.\PhysicalDrive0",
            r"\\?\",
            r"\\?\x",
            r"C:\a|b",
            r"C:\a*b",
            r"C:\file.txt:stream",
            "C:\\a\tb",
            "C:\\a\0",
            "1:\\",
            r"\\server\sh?re",
            "https://example.com",
        ] {
            assert_eq!(LocalPath::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn parents_and_names() {
        let up = |t: &str| p(t).parent().map(|p| p.to_string());
        assert_eq!(up(r"C:\a\b"), Some(r"C:\a".into()));
        assert_eq!(up(r"C:\a"), Some(r"C:\".into()));
        assert_eq!(up(r"C:\"), None);
        assert_eq!(up(r"\\s\h\x"), Some(r"\\s\h".into()));
        assert_eq!(up(r"\\s\h"), Some(r"\\s".into()));
        assert_eq!(up(r"\\s"), None);
        assert_eq!(up(r"\\?\Volume{1}\a"), Some(r"\\?\Volume{1}".into()));
        assert_eq!(up(r"\\?\Volume{1}"), None);

        let name = |t: &str| p(t).file_name().map(|n| n.display().into_owned());
        assert_eq!(name(r"C:\a\b.txt"), Some("b.txt".into()));
        assert_eq!(name(r"C:\"), None);
        assert_eq!(name(r"\\s\h"), None);
        assert_eq!(p(r"C:\").name_or_root(), "C:");
        assert_eq!(p(r"\\s\h").name_or_root(), "h");
        assert_eq!(p(r"\\s").name_or_root(), "s");
        assert_eq!(p(r"\\s\h\x").server().unwrap(), "s".into());
        assert_eq!(p(r"\\s\h\x").share().unwrap(), "h".into());
        assert_eq!(p(r"C:\a").server(), None);
    }

    #[test]
    fn roots() {
        for (path, root) in [
            (r"C:\a\b", r"C:\"),
            (r"\\s\h\x\y", r"\\s\h"),
            (r"\\s", r"\\s"),
            (r"\\?\Volume{1}\a", r"\\?\Volume{1}"),
        ] {
            assert_eq!(p(path).root(), p(root));
            assert!(p(root).is_root());
        }
        assert!(!p(r"C:\a").is_root());
        assert_eq!(p(r"d:\a").drive_letter(), Some('D'));
        assert_eq!(p(r"\\s\h").drive_letter(), None);
        assert!(p(r"\\s").is_server() && !p(r"\\s\h").is_server());
        assert!(p(r"\\s").is_unc() && p(r"\\s\h").is_unc() && !p(r"C:\").is_unc());
    }

    #[test]
    fn joining_cannot_escape() {
        assert_eq!(p(r"C:\").join("a"), Some(p(r"C:\a")));
        assert_eq!(p(r"C:\a").join("b c."), Some(p(r"C:\a\b c.")));
        assert_eq!(p(r"\\s\h").join("x"), Some(p(r"\\s\h\x")));
        for bad in ["", ".", "..", r"a\b", "a/b", r"..\x", "a\0"] {
            assert_eq!(p(r"C:\a").join(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn resolving_typed_text() {
        let at = p(r"C:\work\project");
        assert_eq!(at.resolve("releases"), Some(p(r"C:\work\project\releases")));
        assert_eq!(at.resolve(r"..\other\x"), Some(p(r"C:\work\other\x")));
        assert_eq!(at.resolve(r"..\..\..\.."), Some(p(r"C:\")));
        assert_eq!(at.resolve(r"\Windows"), Some(p(r"C:\Windows")));
        assert_eq!(at.resolve(r"D:\x"), Some(p(r"D:\x")));
        assert_eq!(at.resolve("."), Some(at.clone()));
        assert_eq!(at.resolve(""), None);
        assert_eq!(at.resolve("a|b"), None);
        assert_eq!(p(r"\\s\h\a").resolve(r"\b"), Some(p(r"\\s\h\b")));
    }

    #[test]
    fn forms_for_windows() {
        assert_eq!(wide(p(r"C:\a").to_win32()), r"\\?\C:\a");
        assert_eq!(wide(p(r"C:\").to_win32()), r"\\?\C:\");
        assert_eq!(wide(p(r"\\s\h\x").to_win32()), r"\\?\UNC\s\h\x");
        assert_eq!(wide(p(r"\\s\h").to_win32()), r"\\?\UNC\s\h\");
        assert_eq!(wide(p(r"\\?\Volume{1}").to_win32()), r"\\?\Volume{1}\");
        assert_eq!(wide(p(r"\\?\C:\a").to_shell()), r"C:\a");
    }

    #[test]
    fn long_paths() {
        let mut path = p(r"C:\");
        while path.utf16_len() < 1000 {
            path = path
                .join("a folder with a rather long name in it, fifty chars")
                .unwrap();
        }
        assert!(!path.works_without_prefix());
        assert_eq!(LocalPath::parse(&path.to_string()), Some(path.clone()));
        assert_eq!(
            LocalPath::from_utf16(&path.to_win32()[..path.to_win32().len() - 1]),
            Some(path)
        );
        assert!(p(r"C:\Windows").works_without_prefix());
        for odd in [r"C:\x\aux", r"C:\x\NUL.txt", r"C:\x\dot.", r"C:\space \y"] {
            assert!(!p(odd).works_without_prefix(), "{odd}");
        }
    }

    #[test]
    fn trailing_dots() {
        assert_eq!(
            p(r"C:\Windows.\System32. .").without_trailing_dots(),
            p(r"C:\Windows\System32")
        );
        assert_eq!(p(r"C:\...\x").without_trailing_dots(), p(r"C:\...\x"));
        // The separator protects the space from being trimmed by a text field.
        assert_eq!(p(r"C:\x\a ").to_string(), r"C:\x\a \");
        assert_eq!(p(r"C:\x\a \"), p(r"C:\x\a "));
    }

    #[test]
    fn inside() {
        let inside = |a: &str, b: &str| p(a).is_inside(&p(b));
        assert!(inside(r"C:\Users\Me\x", r"c:\users\me"));
        assert!(inside(r"C:\Users\me", r"C:\Users\me"));
        assert!(inside(r"C:\a", r"C:\"));
        assert!(!inside(r"C:\Users\meg", r"C:\Users\me"));
        assert!(!inside(r"C:\Users", r"C:\Users\me"));
        assert!(inside(r"\\S\H\x", r"\\s\h"));
        assert!(inside(r"\\s\h\x", r"\\s"));
        assert!(p(r"C:\ÄB").is_same(&p(r"c:\äb")));
    }

    #[test]
    fn surrogates_survive() {
        let mut units: Vec<u16> = r"C:\x\".encode_utf16().collect();
        units.extend([0xD800, b'!' as u16]);
        let path = LocalPath::from_utf16(&units).unwrap();
        assert_eq!(&path.to_shell()[..units.len()], units);
        assert_eq!(LocalPath::from_wtf8(path.as_bytes()), Some(path.clone()));
        assert_eq!(
            path.parent().unwrap().join(path.file_name().unwrap()),
            Some(path)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn posix_paths_for_development() {
        assert_eq!(p("/Users/me/").to_string(), "/Users/me");
        assert_eq!(p("/a/../b//c").to_string(), "/b/c");
        assert_eq!(p("/a").parent(), Some(p("/")));
        assert_eq!(p("/").parent(), None);
        assert_eq!(p("/").join("tmp"), Some(p("/tmp")));
        assert_eq!(p(r"/\").file_name().unwrap().display(), r"\"); // an ordinary name on a Mac
        assert_eq!(
            p("/a").join("b\\c").unwrap().file_name().unwrap().display(),
            "b\\c"
        );
        assert!(p("/a/b").is_inside(&p("/")) && p("/a/b").is_inside(&p("/a")));
        assert_eq!(p("/a/b").to_path_buf(), PathBuf::from("/a/b"));
        assert_eq!(p("/a/b").resolve("../c"), Some(p("/a/c")));
    }

    proptest! {
        #[test]
        fn any_text_is_a_path_or_not(text in r#"(([cC]:)|(\\\\)|(\\\\\?\\)|(\\\\\?\\UNC\\)|/)?[a-z.\\/ :?]{0,20}"#) {
            if let Some(path) = LocalPath::parse(&text) {
                // Printing and reading again changes nothing, and walking up ends.
                prop_assert_eq!(LocalPath::parse(&path.to_string()), Some(path.clone()));
                let mut up = path;
                for _ in 0..50 {
                    match up.parent() {
                        Some(parent) => {
                            prop_assert!(parent.as_bytes().len() < up.as_bytes().len());
                            prop_assert!(up.is_inside(&parent));
                            if let Some(name) = up.file_name() {
                                prop_assert_eq!(parent.join(name), Some(up.clone()));
                            }
                            up = parent;
                        }
                        None => break,
                    }
                }
                prop_assert!(up.parent().is_none());
            }
        }
    }
}
