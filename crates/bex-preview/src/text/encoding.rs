//! Which encoding a text is in.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};

/// What the start of a file says about how to read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guess {
    /// The encoding.
    pub encoding: &'static Encoding,
    /// Bytes of a byte order mark, to skip.
    pub mark: usize,
    /// Only ASCII so far, so nearly every encoding would do. Look again when other bytes turn up.
    pub open: bool,
}

/// Guesses from the start of a file. `whole` says that there is nothing after it.
pub fn guess(head: &[u8], whole: bool) -> Guess {
    if let Some((encoding, mark)) = Encoding::for_bom(head) {
        return Guess {
            encoding,
            mark,
            open: false,
        };
    }
    let sure = |encoding| Guess {
        encoding,
        mark: 0,
        open: false,
    };
    if let Some(encoding) = utf16_without_mark(head) {
        return sure(encoding);
    }
    if head.is_ascii() {
        return Guess {
            open: true,
            ..sure(UTF_8)
        };
    }
    match std::str::from_utf8(head) {
        Ok(_) => return sure(UTF_8),
        // The cut went through a letter, which is not a mistake.
        Err(e) if !whole && e.error_len().is_none() => return sure(UTF_8),
        Err(_) => {}
    }
    sure(legacy(head))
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
    use encoding_rs::{ISO_8859_8, WINDOWS_1255};

    const HEBREW: &str =
        "רשימת ציוד\r\nשלום עולם, זו שורה בעברית עם מספרים 12345\r\nמחשב נייד, מדפסת, כיסא\r\n";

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
        assert_eq!(guess(b"\xFF\xFEa\0", true).encoding, UTF_16LE);
        assert_eq!(guess(b"\xFE\xFF\0a", true).encoding, UTF_16BE);
    }

    #[test]
    fn without_marks() {
        assert!(guess(b"plain text", true).open);
        assert_eq!(guess(HEBREW.as_bytes(), true).encoding, UTF_8);
        // Cut in the middle of a letter.
        assert_eq!(guess(&HEBREW.as_bytes()[..11], false).encoding, UTF_8);
        assert_eq!(guess(&utf16(HEBREW, false), true).encoding, UTF_16LE);
        assert_eq!(guess(&utf16(HEBREW, true), true).encoding, UTF_16BE);
        let (bytes, _, lost) = WINDOWS_1255.encode(HEBREW);
        assert!(!lost);
        let found = guess(&bytes, true).encoding;
        assert!(found == WINDOWS_1255 || found == ISO_8859_8, "{found:?}");
        let (bytes, _, _) =
            WINDOWS_1252.encode("Un café à la crème, s'il vous plaît. Où êtes-vous ?");
        assert_eq!(guess(&bytes, true).encoding, WINDOWS_1252);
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
