//! Names in archives: which characters the bytes stand for, and what they may be called on a Windows disk.

use std::borrow::Cow;

use bex_core::name::NameRef;

/// How the names in an archive are written, as a Windows code page number.
///
/// Only names that don't say themselves are read this way: most archives of the last fifteen years mark their names as
/// UTF-8, or have no letters outside ASCII.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Encoding(u16);

impl Encoding {
    /// Unicode.
    pub const UTF_8: Self = Self(65001);
    /// Hebrew as DOS, and Windows' own zip folders, wrote it.
    pub const HEBREW_DOS: Self = Self(862);
    /// Hebrew as Windows programs wrote it.
    pub const HEBREW_WINDOWS: Self = Self(1255);
    /// Western European, Windows.
    pub const WESTERN: Self = Self(1252);
    /// The United States, DOS.
    pub const WESTERN_DOS: Self = Self(437);

    /// What an "Encoding" menu offers besides "Automatic" and the system's own, [`Encoding::system`].
    pub const CHOICES: [Self; 5] = [
        Self::HEBREW_DOS,
        Self::HEBREW_WINDOWS,
        Self::WESTERN,
        Self::WESTERN_DOS,
        Self::UTF_8,
    ];

    /// The code page of console programs on this computer, which is what Explorer assumes.
    pub fn system() -> Self {
        Self::from_code_page(bex_platform::legacy::oem_code_page()).unwrap_or(Self::WESTERN_DOS)
    }

    /// An encoding by its Windows number. `None` if Bex can't read it.
    pub fn from_code_page(number: u16) -> Option<Self> {
        let known = number == Self::UTF_8.0
            || oem_cp::code_table::DECODING_TABLE_CP_MAP.contains_key(&number)
            || multibyte(number).is_some();
        known.then_some(Self(number))
    }

    /// The Windows number: 862, 1255, 65001.
    pub fn code_page(self) -> u16 {
        self.0
    }

    /// Reads a name. Bytes that mean nothing become U+FFFD.
    pub fn decode(self, name: &[u8]) -> Cow<'_, str> {
        // Not for Japanese, where one byte of ASCII is another character: that one is the backslash.
        if name.is_ascii() || self == Self::UTF_8 {
            return String::from_utf8_lossy(name);
        }
        if let Some(encoding) = multibyte(self.0) {
            return encoding.decode_without_bom_handling(name).0;
        }
        match oem_cp::code_table::DECODING_TABLE_CP_MAP.get(&self.0) {
            Some(table) => Cow::Owned(table.decode_string_lossy(name)),
            None => String::from_utf8_lossy(name),
        }
    }

    /// Guesses for a whole archive, from all names that are neither ASCII nor UTF-8. The system's if nothing speaks
    /// against it.
    ///
    /// General guessing by letter statistics takes Hebrew DOS names for Russian (engines.md, section 1). But the
    /// Hebrew letters lie together, in a different place in each of the two Hebrew code pages, so looking at where the
    /// bytes are is enough.
    pub(crate) fn guess<'a>(names: impl Iterator<Item = &'a [u8]>) -> Self {
        /// Letters, and runs of at least two. One alone could be an accented letter in a Western name.
        #[derive(Default)]
        struct Seen {
            letters: usize,
            words: usize,
        }
        let (mut dos, mut windows, mut other) = (Seen::default(), Seen::default(), 0);
        for name in names {
            for word in name.split(u8::is_ascii).filter(|word| !word.is_empty()) {
                let all_in = |range: std::ops::RangeInclusive<u8>| {
                    word.iter().all(|byte| range.contains(byte))
                };
                let seen = if all_in(0x80..=0x9A) {
                    &mut dos
                } else if all_in(0xE0..=0xFA) {
                    &mut windows
                } else {
                    other += word.len();
                    continue;
                };
                seen.letters += word.len();
                seen.words += usize::from(word.len() > 1);
            }
        }
        if dos.words > 0 && dos.letters > other && dos.letters > windows.letters {
            Self::HEBREW_DOS
        } else if windows.words > 0 && windows.letters > other {
            Self::HEBREW_WINDOWS
        } else {
            Self::system()
        }
    }
}

/// The encodings that aren't a plain table of 128 characters, and the Windows ones.
fn multibyte(code_page: u16) -> Option<&'static encoding_rs::Encoding> {
    Some(match code_page {
        932 => encoding_rs::SHIFT_JIS,
        936 | 54936 => encoding_rs::GB18030,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        20866 => encoding_rs::KOI8_R,
        _ => return None,
    })
}

/// What separates the parts of a path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Separators {
    /// `/` only. A backslash is a character like any other.
    Slash,
    /// Both. The zip format wants `/`, but several Windows programs have written `\`.
    Both,
}

/// Why a path from an archive can't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BadPath {
    /// It wants to go up.
    Outside,
    /// It has too many folders or characters.
    TooLong,
}

/// More folders inside each other than this are refused. Honest archives have a few dozen. A path in a hostile one can
/// have a million: each has to be created and deleted one by one, and other programs can't delete the result.
pub(crate) const DEEPEST: usize = 256;
/// The most characters a path on Windows can have, in UTF-16 units.
const LONGEST_PATH: usize = 32_767;

/// Splits a path from an archive into names that are safe to use below a folder.
///
/// - The root, a drive and `.` are dropped, so `/etc/x` and `C:\x` land inside like everything else.
/// - Anything with `..` in it is refused, also when it would come back: no honest program writes that.
/// - Each name goes through [`safe_name`].
pub(crate) fn split(path: &str, separators: Separators) -> Result<Vec<Cow<'_, str>>, BadPath> {
    // Every unit takes at least a byte.
    if path.len() > LONGEST_PATH && path.encode_utf16().nth(LONGEST_PATH).is_some() {
        return Err(BadPath::TooLong);
    }
    let mut path = path;
    if separators == Separators::Both
        && let [letter, b':', ..] = path.as_bytes()
        && letter.is_ascii_alphabetic()
    {
        path = &path[2..];
    }
    let mut names = Vec::new();
    for part in path.split(|c| c == '/' || (c == '\\' && separators == Separators::Both)) {
        match part {
            "" | "." => {}
            // Win32 drops dots and spaces at the end, so these mean the same to a careless program.
            _ if part.trim_end_matches([' ', '.']).is_empty() && part.starts_with("..") => {
                return Err(BadPath::Outside);
            }
            _ if names.len() > DEEPEST => return Err(BadPath::TooLong),
            _ => names.push(safe_name(part)),
        }
    }
    Ok(names)
}

/// The most a name may have, in UTF-16 units.
const LONGEST: usize = 255;

/// The name to use on a Windows disk for a name from an archive.
///
/// Changes as little as possible: characters Windows forbids become `_`, and so does a dot or space at the end. A `:`
/// among them would otherwise write into a hidden stream of another file. A device name gets a `_` in front, and a
/// name that is too long is cut before its extension.
pub(crate) fn safe_name(name: &str) -> Cow<'_, str> {
    if NameRef::new(name).problem().is_none() {
        return Cow::Borrowed(name);
    }
    let mut safe: String = name
        .chars()
        .map(|c| match c {
            '\0'..='\x1F' | '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let kept = safe.trim_end_matches([' ', '.']).len();
    let end: String = "_".repeat(safe.len() - kept);
    safe.replace_range(kept.., &end);
    if NameRef::new(&safe).is_reserved() {
        safe.insert(0, '_');
    }
    Cow::Owned(shorten(&safe, 0))
}

/// Cuts a name so that `room` more units fit, keeping the extension if it is a sensible one.
fn shorten(name: &str, room: usize) -> String {
    let limit = LONGEST - room;
    let units = |text: &str| text.chars().map(char::len_utf16).sum::<usize>();
    if units(name) <= limit {
        return name.into();
    }
    let extension = NameRef::new(name).extension().len();
    let extension = if (1..=20).contains(&extension) {
        &name[name.len() - extension - 1..]
    } else {
        ""
    };
    let mut left = limit - units(extension);
    let stem: String = name
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= left;
            left = left.saturating_sub(c.len_utf16());
            fits
        })
        .collect();
    let stem = stem.trim_end_matches([' ', '.']);
    format!("{stem}{extension}")
}

/// `report.pdf` with the number 2 is `report (2).pdf`.
pub(crate) fn numbered(name: &str, number: u32) -> String {
    let suffix = format!(" ({number})");
    let name = shorten(name, suffix.len());
    let (stem, extension) = NameRef::new(&name).split_for_rename();
    // Both parts were cut out of text at an ASCII dot, so they are text.
    let part = |name: NameRef<'_>| name.display().into_owned();
    format!("{}{suffix}{}", part(stem), part(extension))
}

/// Calls `f` with the characters of a name as NTFS compares them: in upper case where that is a single character.
pub(crate) fn fold(name: &str, mut f: impl FnMut(char)) {
    for c in name.chars() {
        if c.is_ascii() {
            f(c.to_ascii_uppercase());
            continue;
        }
        let mut upper = c.to_uppercase();
        f(match (upper.next(), upper.next()) {
            (Some(single), None) => single,
            _ => c,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn guess(names: &[&[u8]]) -> Encoding {
        Encoding::guess(names.iter().copied())
    }

    fn encode(text: &str, code_page: u16) -> Vec<u8> {
        if let Some(encoding) = multibyte(code_page) {
            return encoding.encode(text).0.into_owned();
        }
        let table = oem_cp::code_table::ENCODING_TABLE_CP_MAP
            .get(&code_page)
            .unwrap();
        oem_cp::encode_string_checked(text, table).unwrap()
    }

    #[test]
    fn hebrew_is_recognized_in_both_code_pages() {
        let names = [
            "חשבונית מס 2019.pdf",
            "דוח שנתי/סיכום פגישה.docx",
            "תמונות/קיץ 1.jpg",
            "שלום.txt",
        ];
        for encoding in [Encoding::HEBREW_DOS, Encoding::HEBREW_WINDOWS] {
            let raw = names.map(|name| encode(name, encoding.code_page()));
            let raw = raw.each_ref().map(Vec::as_slice);
            assert_eq!(guess(&raw), encoding);
            assert_eq!(raw.map(|name| encoding.decode(name).into_owned()), names);
        }
    }

    #[test]
    fn everything_else_is_the_systems() {
        let western = ["Übersicht.pdf", "résumé.docx", "España año.txt"];
        let raw = western.map(|name| encode(name, 437));
        let raw = raw.each_ref().map(Vec::as_slice);
        assert_eq!(guess(&raw), Encoding::system());
        assert_eq!(
            raw.map(|name| Encoding::WESTERN_DOS.decode(name).into_owned()),
            western
        );
        assert_eq!(guess(&[]), Encoding::system());
        let japanese = encode("請求書 2026.pdf", 932);
        assert_eq!(guess(&[&japanese]), Encoding::system());
        let shift_jis = Encoding::from_code_page(932).unwrap();
        assert_eq!(shift_jis.decode(&japanese), "請求書 2026.pdf");
        assert_eq!(Encoding::from_code_page(12345), None);
        for choice in Encoding::CHOICES {
            assert_eq!(Encoding::from_code_page(choice.code_page()), Some(choice));
        }
    }

    #[test]
    fn paths_stay_below() {
        let both = |path| {
            let names = split(path, Separators::Both).ok()?;
            Some(names.join("|"))
        };
        for (path, names) in [
            ("readme.txt", "readme.txt"),
            ("a/b/c.txt", "a|b|c.txt"),
            ("./a//b/", "a|b"),
            ("/evil-absolute.txt", "evil-absolute.txt"),
            ("C:/evil-drive.txt", "evil-drive.txt"),
            ("C:evil.txt", "evil.txt"),
            (r"\\server\share\x", "server|share|x"),
            (r"\\?\C:\x", "_|C_|x"),
            (r"a\b", "a|b"),
            ("a/file.txt:hidden", "a|file.txt_hidden"),
            ("", ""),
        ] {
            assert_eq!(both(path).as_deref(), Some(names), "{path}");
        }
        for path in [
            "../evil.txt",
            "docs/../../evil-nested.txt",
            r"..\evil-backslash.txt",
            "a/../b",
            "a/..",
            "a/...",
            "a/.. /b",
            "a/.. ./b",
            "C:../x",
        ] {
            assert_eq!(
                split(path, Separators::Both),
                Err(BadPath::Outside),
                "{path}"
            );
        }
        let unix = |path| {
            let names = split(path, Separators::Slash).ok()?;
            Some(names.join("|"))
        };
        assert_eq!(unix(r"dev\x2ddisk").as_deref(), Some("dev_x2ddisk"));
        assert_eq!(unix("C:/x").as_deref(), Some("C_|x"));
        assert_eq!(unix(r"..\x").as_deref(), Some(".._x"));
        assert_eq!(unix("../x"), None);
    }

    #[test]
    fn paths_have_an_end() {
        let parts = |path: &str| split(path, Separators::Both).map(|names| names.len());
        let deep = |folders| "a/".repeat(folders) + "f";
        assert_eq!(parts(&deep(DEEPEST)), Ok(DEEPEST + 1));
        assert_eq!(parts(&deep(DEEPEST + 1)), Err(BadPath::TooLong));
        assert_eq!(parts(&deep(5_000_000)), Err(BadPath::TooLong));
        let long = |names, letter: &str| (letter.repeat(200) + "/").repeat(names);
        assert_eq!(parts(&long(162, "x")), Ok(162));
        assert_eq!(parts(&long(164, "x")), Err(BadPath::TooLong));
        // Two bytes each, but only one unit.
        assert_eq!(parts(&long(162, "ש")), Ok(162));
        assert_eq!(parts(&long(164, "ש")), Err(BadPath::TooLong));
    }

    #[test]
    fn names_windows_refuses() {
        for (name, safe) in [
            ("fine.txt", "fine.txt"),
            ("שלום 📸.zip", "שלום 📸.zip"),
            ("a:b", "a_b"),
            ("what?.txt", "what_.txt"),
            ("tab\there", "tab_here"),
            ("dot.", "dot_"),
            ("dots...", "dots___"),
            ("space ", "space_"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("Com1.log", "_Com1.log"),
            ("CONSOLE", "CONSOLE"),
        ] {
            assert_eq!(safe_name(name), safe);
        }
        let long = "x".repeat(300) + ".tar";
        assert_eq!(safe_name(&long).len(), 255);
        assert!(safe_name(&long).ends_with("x.tar"));
        assert_eq!(numbered(&safe_name(&long), 12).len(), 255);
        assert!(numbered(&safe_name(&long), 12).ends_with("x (12).tar"));
        assert_eq!(numbered("report.pdf", 2), "report (2).pdf");
        assert_eq!(numbered(".gitignore", 2), ".gitignore (2)");
        assert_eq!(numbered("folder", 3), "folder (3)");
    }

    proptest! {
        #[test]
        fn no_name_is_left_that_windows_refuses(name in "\\PC{1,40}|[a-c.: \\\\/*\u{0}-\u{1f}]{1,12}|(CON|com9|LPT1)[. :a]{0,4}|\\PC{250,280}") {
            let safe = safe_name(&name);
            prop_assert_eq!(NameRef::new(&safe).problem(), None, "{:?} -> {:?}", name, safe);
            prop_assert_eq!(NameRef::new(&numbered(&safe, 4_000_000_000)).problem(), None);
        }

        #[test]
        fn no_path_escapes(path in "(\\.{1,3}|[a-c]|/|\\\\|:| ){0,12}") {
            for separators in [Separators::Both, Separators::Slash] {
                for name in split(&path, separators).unwrap_or_default() {
                    prop_assert_eq!(NameRef::new(&name).problem(), None, "{:?} -> {:?}", path, name);
                }
            }
        }
    }
}
