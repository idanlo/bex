//! Which encoding a text is in.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};

use crate::tree::names::Legacy;

/// How letters are written as bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Charset {
    /// One that browsers know.
    Web(&'static Encoding),
    /// Code page 862. The command prompt of a Hebrew Windows writes it into files, and old programs do; browsers never
    /// knew it.
    HebrewDos,
}

/// What [`Charset::HebrewDos`] is called.
const HEBREW_DOS: &str = "IBM862";

impl Charset {
    /// By one of its names, in any case.
    pub fn for_label(label: &str) -> Option<Self> {
        if label.eq_ignore_ascii_case(HEBREW_DOS) {
            return Some(Self::HebrewDos);
        }
        Encoding::for_label(label.as_bytes()).map(Self::Web)
    }

    /// The name for the menus. The official ones write Windows' own in lower case.
    pub fn name(self) -> String {
        match self {
            Self::Web(encoding) => encoding.name().replace("windows-", "Windows-"),
            Self::HebrewDos => HEBREW_DOS.into(),
        }
    }

    pub fn decode(self, bytes: &[u8]) -> Cow<'_, str> {
        match self {
            Self::Web(encoding) => encoding.decode_without_bom_handling(bytes).0,
            Self::HebrewDos => Legacy::HebrewDos.decode(bytes).into(),
        }
    }

    /// For letters of two bytes: whether the zero of an ASCII letter comes first.
    pub fn wide(self) -> Option<bool> {
        match self {
            Self::Web(encoding) if encoding == UTF_16LE => Some(false),
            Self::Web(encoding) if encoding == UTF_16BE => Some(true),
            _ => None,
        }
    }
}

/// What the start of a file says about how to read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guess {
    /// The encoding.
    pub encoding: Charset,
    /// Bytes of a byte order mark, to skip.
    pub mark: usize,
    /// Only ASCII so far, so nearly every encoding would do. Look again when other bytes turn up.
    pub open: bool,
    /// Every letter so far is one in this encoding, or a mark says which one it is. Otherwise it is the most likely one.
    pub exact: bool,
}

/// Guesses from the start of a file. `whole` says that there is nothing after it.
pub fn guess(head: &[u8], whole: bool) -> Guess {
    if let Some((encoding, mark)) = Encoding::for_bom(head) {
        return Guess {
            encoding: Charset::Web(encoding),
            mark,
            open: false,
            exact: true,
        };
    }
    let sure = |encoding| Guess {
        encoding: Charset::Web(encoding),
        mark: 0,
        open: false,
        exact: false,
    };
    if let Some(encoding) = utf16_without_mark(head) {
        return sure(encoding);
    }
    if head.is_ascii() {
        return Guess {
            open: true,
            exact: true,
            ..sure(UTF_8)
        };
    }
    let exact = || Guess {
        exact: true,
        ..sure(UTF_8)
    };
    match std::str::from_utf8(head) {
        Ok(_) => return exact(),
        // The cut went through a letter, which is not a mistake.
        Err(e) if !whole && e.error_len().is_none() => return exact(),
        Err(_) if is_nearly_utf8(head) => return sure(UTF_8),
        Err(_) => {}
    }
    if is_hebrew_dos(head) {
        return Guess {
            encoding: Charset::HebrewDos,
            mark: 0,
            open: false,
            exact: false,
        };
    }
    sure(legacy(head))
}

/// [`guess`] for a text that may have its first letter that isn't ASCII far down.
fn guess_all(text: &[u8]) -> Guess {
    let head = |from: usize| &text[from..text.len().min(from + super::HEAD)];
    let first = guess(head(0), false);
    match text.iter().position(|b| !b.is_ascii()) {
        Some(at) if first.open => guess(head(at), false),
        _ => first,
    }
}

/// Where the last whole line of a text ends. 0 if it has no line end.
pub fn after_last_line(text: &[u8]) -> usize {
    match guess_all(text).encoding.wide() {
        None => memchr::memrchr(b'\n', text).map_or(0, |at| at + 1),
        Some(zero_first) => {
            let end = if zero_first { [0, b'\n'] } else { [b'\n', 0] };
            let units = text.as_chunks::<2>().0;
            units
                .iter()
                .rposition(|u| *u == end)
                .map_or(0, |at| at * 2 + 2)
        }
    }
}

/// The length of a text without the letter that a cut at its end went through.
pub fn whole_letters(text: &[u8]) -> usize {
    let encoding = guess_all(text).encoding;
    let from = match encoding {
        // A letter that starts anywhere is found again within a few bytes.
        _ if encoding.wide().is_some() => text.len().saturating_sub(64) & !1,
        Charset::Web(web) if web == UTF_8 => text.len().saturating_sub(64),
        // In Chinese and Japanese ones only a line end is sure to be no half of a letter.
        _ => after_last_line(text),
    };
    let ends_well = |end: &usize| !encoding.decode(&text[from..*end]).ends_with('\u{FFFD}');
    (from.max(text.len().saturating_sub(3))..=text.len())
        .rev()
        .find(ends_well)
        .unwrap_or(text.len())
}

/// Whether this is UTF-8 with a few mistakes in it: a log that was cut in the middle of a letter, a stray byte. Letters
/// of other encodings hardly ever make up one of UTF-8 by chance.
fn is_nearly_utf8(bytes: &[u8]) -> bool {
    // Cut at the start, up to three bytes of a letter are left.
    let torn = bytes.iter().take(3).take_while(|b| **b & 0xC0 == 0x80);
    let bytes = &bytes[torn.count()..];
    let (mut letters, mut mistakes) = (0usize, 0usize);
    let mut chunks = bytes.utf8_chunks().peekable();
    while let Some(chunk) = chunks.next() {
        letters += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        let wrong = chunk.invalid();
        let cut = chunks.peek().is_none()
            && std::str::from_utf8(wrong).is_err_and(|e| e.error_len().is_none());
        mistakes += usize::from(!wrong.is_empty() && !cut);
    }
    match mistakes {
        0 => letters >= 2,
        1 => letters >= 5,
        _ => letters >= mistakes * 10,
    }
}

/// Whether this is Hebrew in code page 862. Detectors take it for Russian.
///
/// Its letters are where Windows' own code pages have dashes and quotes, and Western DOS its accents: neither come as
/// whole words. Russian DOS has its capitals there, but its small letters elsewhere.
fn is_hebrew_dos(bytes: &[u8]) -> bool {
    let (mut hebrew, mut other) = (0, 0);
    let mut at = 0;
    for run in bytes.split_inclusive(u8::is_ascii) {
        let start = at;
        at += run.len();
        let run = run
            .strip_suffix(&[bytes[at - 1]])
            .filter(|_| bytes[at - 1].is_ascii())
            .unwrap_or(run);
        // Tables are drawn with these.
        if run.iter().all(|b| (0xB0..=0xDF).contains(b)) {
            continue;
        }
        let is_letter = |at: Option<usize>| {
            at.and_then(|at| bytes.get(at))
                .is_some_and(u8::is_ascii_alphabetic)
        };
        let within = is_letter(start.checked_sub(1)) || is_letter(Some(start + run.len()));
        if within || run.iter().any(|b| !(0x80..=0x9A).contains(b)) {
            other += run.len();
        } else if run.len() > 1 {
            hebrew += run.len();
        }
    }
    hebrew >= 4 && hebrew > other * 4
}

/// The most likely code page of bytes that are not UTF-8.
pub fn legacy(bytes: &[u8]) -> &'static Encoding {
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let found = detector.guess(None, chardetng::Utf8Detection::Deny);
    // What browsers call windows-1252 is the answer to "no idea" too, which suits us.
    if found == UTF_8 { WINDOWS_1252 } else { found }
}

/// Text in UTF-16 that doesn't say so has a zero in nearly every second byte, as long as part of it is ASCII. Hebrew
/// and other letters have a constant byte there instead, but spaces, digits and line ends still are zeros.
fn utf16_without_mark(head: &[u8]) -> Option<&'static Encoding> {
    let head = &head[..head.len().min(4096) & !1];
    if head.len() < 8 {
        return None;
    }
    let (mut even, mut odd) = (0, 0);
    for [a, b] in head.as_chunks::<2>().0 {
        // A zero letter is no text in either order.
        if *a == 0 && *b == 0 {
            return None;
        }
        even += usize::from(*a == 0);
        odd += usize::from(*b == 0);
    }
    let units = head.len() / 2;
    // At least one unit in ten, and hardly any on the other side.
    let clear = |zeros: usize, others: usize| zeros * 10 >= units && others * 50 <= zeros;
    if clear(odd, even) {
        Some(UTF_16LE)
    } else if clear(even, odd) {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// Whether the start of a file is not text: it has a zero byte, and is not UTF-16.
pub fn is_binary(head: &[u8]) -> bool {
    let start = &head[..head.len().min(4096)];
    if Encoding::for_bom(head).is_some_and(|(e, _)| e != UTF_8)
        || utf16_without_mark(head).is_some()
    {
        return false;
    }
    memchr::memchr(0, start).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{ISO_8859_8, WINDOWS_1251, WINDOWS_1255};

    const HEBREW: &str =
        "רשימת ציוד\r\nשלום עולם, זו שורה בעברית עם מספרים 12345\r\nמחשב נייד, מדפסת, כיסא\r\n";

    fn found(bytes: &[u8], whole: bool) -> &'static Encoding {
        match guess(bytes, whole).encoding {
            Charset::Web(encoding) => encoding,
            other => panic!("{other:?}"),
        }
    }

    fn utf16(text: &str, big: bool) -> Vec<u8> {
        let bytes = |u: u16| {
            if big {
                u.to_be_bytes()
            } else {
                u.to_le_bytes()
            }
        };
        text.encode_utf16().flat_map(bytes).collect()
    }

    #[test]
    fn marks() {
        assert_eq!(guess(b"\xEF\xBB\xBFabc", true).mark, 3);
        assert_eq!(found(b"\xFF\xFEa\0", true), UTF_16LE);
        assert_eq!(found(b"\xFE\xFF\0a", true), UTF_16BE);
    }

    #[test]
    fn without_marks() {
        assert!(guess(b"plain text", true).open);
        assert_eq!(found(HEBREW.as_bytes(), true), UTF_8);
        // Cut in the middle of a letter.
        assert_eq!(found(&HEBREW.as_bytes()[..11], false), UTF_8);
        assert_eq!(found(&utf16(HEBREW, false), true), UTF_16LE);
        assert_eq!(found(&utf16(HEBREW, true), true), UTF_16BE);
        let (bytes, _, lost) = WINDOWS_1255.encode(HEBREW);
        assert!(!lost);
        let hebrew = found(&bytes, true);
        assert!(hebrew == WINDOWS_1255 || hebrew == ISO_8859_8, "{hebrew:?}");
        let (bytes, _, _) =
            WINDOWS_1252.encode("Un café à la crème, s'il vous plaît. Où êtes-vous ?");
        assert_eq!(found(&bytes, true), WINDOWS_1252);
    }

    #[test]
    fn utf8_with_a_mistake_in_it() {
        let log = "2026-12-24 08:00:01 INFO שלום עולם, הפעולה הושלמה\n".repeat(200);
        let log = log.as_bytes();
        assert!(std::str::from_utf8(&log[26..]).is_err());
        for (what, bytes) in [
            ("a stray byte", [log, b"\xFF", log].concat()),
            ("cut at the start", log[26..].to_vec()),
            ("cut at the end", log[..log.len() - 2].to_vec()),
            ("cut at both", log[26..log.len() - 2].to_vec()),
            ("one line of it", [&log[26..70], b"\xE9\n"].concat()),
        ] {
            for whole in [true, false] {
                assert_eq!(found(&bytes, whole), UTF_8, "{what}");
            }
        }
        // These stay what they are, also when they are short.
        for text in [
            "שלום",
            "שלום עולם",
            "ERROR: הקובץ לא נמצא",
            "name;שם\r\n1;דוד",
        ] {
            let (bytes, _, _) = WINDOWS_1255.encode(text);
            assert_eq!(guess(&bytes, true).encoding.decode(&bytes), text);
        }
        for (text, encoding) in [
            ("Größe: 12 cm", WINDOWS_1252),
            ("naïve café", WINDOWS_1252),
            ("It’s “quoted” — with dashes – and … dots”", WINDOWS_1252),
            ("Привет мир", WINDOWS_1251),
        ] {
            let (bytes, _, _) = encoding.encode(text);
            assert_eq!(found(&bytes, true), encoding, "{text}");
        }
    }

    #[test]
    fn hebrew_from_dos() {
        // As `dir > list.txt` writes it on a Hebrew Windows.
        let dir = " ספריה של C:\\כלים\r\n\r\n24/12/2026  08:00    <DIR>  חשבוניות\r\n  12 קבצים\r\n ┌──┐\r\n";
        let one = |c: char| match c {
            'א'..='ת' => vec![(c as u32 - 0x5D0) as u8 + 0x80],
            '┌' => vec![0xDA],
            '─' => vec![0xC4],
            '┐' => vec![0xBF],
            c => vec![c as u8],
        };
        let bytes: Vec<u8> = dir.chars().flat_map(one).collect();
        let guess = guess(&bytes, true);
        assert_eq!(guess.encoding, Charset::HebrewDos);
        assert_eq!(guess.encoding.decode(&bytes), dir);
        assert_eq!(Charset::for_label("ibm862"), Some(Charset::HebrewDos));

        // French, and Russian with its small letters.
        assert!(!is_hebrew_dos(
            b"La facture a \x82t\x82 cr\x82\x82e hier, \x85 midi"
        ));
        assert!(!is_hebrew_dos(
            b"\x8F\xE0\xA8\xA2\xA5\xE2 \xAC\xA8\xE0, \x8A\x80\x8A \xA4\xA5\xAB\xA0"
        ));
        assert!(!is_hebrew_dos(b"one \x97 two \x97 \x93three\x94 \x85\x94"));
    }

    #[test]
    fn binary() {
        assert!(is_binary(b"\x7FELF\x02\x01\x01\0\0\0\0\0\0\0\0\0"));
        assert!(!is_binary(HEBREW.as_bytes()));
        assert!(!is_binary(&utf16(HEBREW, false)));
        assert!(!is_binary(b""));
        assert!(is_binary(&[0; 100]));
    }
}
