//! WTF-8: UTF-8 that may also hold unpaired surrogates.
//!
//! NTFS stores names as arbitrary 16-bit units, so a name can contain half of a surrogate pair. Such a name has no
//! UTF-8 form, and any program that goes through `String` loses the file. WTF-8 encodes the lone unit as the three
//! bytes UTF-8 would use for that number, and everything else exactly as UTF-8 does. Converting from UTF-16 and back
//! gives the same units, and a name without lone surrogates is ordinary UTF-8.
//!
//! The one rule beyond UTF-8: a high surrogate directly followed by a low one must be stored as the one four-byte
//! character they make. All functions here keep that rule.

use std::borrow::Cow;

/// Walks WTF-8 as valid strings separated by lone surrogates.
///
/// Each item is a stretch of UTF-8 and the unit that follows it, if any. Bytes that are not WTF-8 at all come out as
/// U+FFFD, one per byte, so the walk always ends.
pub(crate) struct Chunks<'a> {
    rest: &'a [u8],
}

pub(crate) fn chunks(bytes: &[u8]) -> Chunks<'_> {
    Chunks { rest: bytes }
}

impl<'a> Iterator for Chunks<'a> {
    type Item = (&'a str, Option<u16>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        match std::str::from_utf8(self.rest) {
            Ok(all) => {
                self.rest = &[];
                Some((all, None))
            }
            Err(e) => {
                let (good, bad) = self.rest.split_at(e.valid_up_to());
                let good = std::str::from_utf8(good).unwrap_or_default();
                let (unit, used) = match surrogate(bad) {
                    Some(unit) => (unit, 3),
                    None => (0xFFFD, 1),
                };
                self.rest = &bad[used..];
                Some((good, Some(unit)))
            }
        }
    }
}

/// The lone surrogate at the start of `bytes`, if there is one.
fn surrogate(bytes: &[u8]) -> Option<u16> {
    match bytes {
        [0xED, b @ 0xA0..=0xBF, c @ 0x80..=0xBF, ..] => {
            Some(0xD000 | (*b as u16 & 0x3F) << 6 | (*c as u16 & 0x3F))
        }
        _ => None,
    }
}

/// Appends the WTF-8 form of UTF-16 units.
pub(crate) fn push_utf16(units: &[u16], out: &mut impl Extend<u8>) {
    if units.iter().all(|&u| u < 0x80) {
        out.extend(units.iter().map(|&u| u as u8));
        return;
    }
    let mut buf = [0u8; 4];
    for c in char::decode_utf16(units.iter().copied()) {
        match c {
            Ok(c) => out.extend(c.encode_utf8(&mut buf).bytes()),
            Err(e) => out.extend(encode_surrogate(e.unpaired_surrogate())),
        }
    }
}

fn encode_surrogate(unit: u16) -> [u8; 3] {
    [
        0xED,
        0x80 | (unit >> 6 & 0x3F) as u8,
        0x80 | (unit & 0x3F) as u8,
    ]
}

/// Appends the UTF-16 form of WTF-8 bytes. The exact inverse of [`push_utf16`].
pub(crate) fn push_units(bytes: &[u8], out: &mut impl Extend<u16>) {
    if bytes.is_ascii() {
        out.extend(bytes.iter().map(|&b| b as u16));
        return;
    }
    for (text, unit) in chunks(bytes) {
        out.extend(text.encode_utf16());
        out.extend(unit);
    }
}

/// Number of UTF-16 units in the name, which is what Windows' length limits count.
pub(crate) fn utf16_len(bytes: &[u8]) -> usize {
    if bytes.is_ascii() {
        return bytes.len();
    }
    chunks(bytes)
        .map(|(text, unit)| {
            text.chars().map(char::len_utf16).sum::<usize>() + unit.is_some() as usize
        })
        .sum()
}

/// The name as text, with U+FFFD in place of each lone surrogate. Borrows when there are none.
pub(crate) fn to_lossy(bytes: &[u8]) -> Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(bytes.len());
    for (text, unit) in chunks(bytes) {
        out.push_str(text);
        if unit.is_some() {
            out.push('\u{FFFD}');
        }
    }
    Cow::Owned(out)
}

/// Whether the bytes are well-formed WTF-8.
pub(crate) fn is_valid(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    let mut after_high = false;
    while let Err(e) = std::str::from_utf8(rest) {
        let at = e.valid_up_to();
        let Some(unit) = surrogate(&rest[at..]) else {
            return false;
        };
        let low = unit >= 0xDC00;
        if at == 0 && after_high && low {
            return false; // a pair stored as two halves: the same name would have two spellings
        }
        after_high = !low;
        rest = &rest[at + 3..];
    }
    true
}

/// Bytes from an outside source, made into WTF-8. Anything malformed becomes U+FFFD.
#[cfg_attr(windows, allow(dead_code))] // only Unix hands us names as raw bytes
pub(crate) fn sanitize(bytes: &[u8]) -> Cow<'_, [u8]> {
    if is_valid(bytes) {
        return Cow::Borrowed(bytes);
    }
    let mut units = Vec::new();
    push_units(bytes, &mut units);
    let mut out = Vec::new();
    push_utf16(&units, &mut out);
    Cow::Owned(out)
}

/// Appends the name with letters in lower case, for comparisons that ignore case. Lone surrogates stay as they are.
pub(crate) fn push_folded(bytes: &[u8], out: &mut Vec<u8>) {
    if bytes.is_ascii() {
        out.extend(bytes.iter().map(u8::to_ascii_lowercase));
        return;
    }
    let mut buf = [0u8; 4];
    for (text, unit) in chunks(bytes) {
        for c in text.chars().flat_map(char::to_lowercase) {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        out.extend(unit.map(encode_surrogate).iter().flatten());
    }
}

/// [`push_folded`] into a new buffer.
pub(crate) fn folded(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    push_folded(bytes, &mut out);
    out
}

/// Whether two names are equal when case is ignored, as they are for NTFS.
pub(crate) fn eq_ignore_case(a: &[u8], b: &[u8]) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        folded(a) == folded(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn there_and_back(units: &[u16]) {
        let mut bytes = Vec::new();
        push_utf16(units, &mut bytes);
        assert!(is_valid(&bytes), "{units:x?} gave invalid WTF-8 {bytes:x?}");
        let mut back = Vec::new();
        push_units(&bytes, &mut back);
        assert_eq!(back, units);
        assert_eq!(utf16_len(&bytes), units.len());
    }

    #[test]
    fn lone_surrogates_survive() {
        there_and_back(&[0x61, 0xD800, 0x62]);
        there_and_back(&[0xDC00]);
        there_and_back(&[0xD800, 0xD800, 0xDC00]); // lone, then a pair
        there_and_back(&[0xDC00, 0xD800]); // wrong order: both alone
        there_and_back(&[0xD83D, 0xDE9A]); // a truck
        assert_eq!(to_lossy(&[b'a', 0xED, 0xA0, 0x80, b'b']), "a\u{FFFD}b");
    }

    #[test]
    fn a_split_pair_is_not_valid() {
        assert!(!is_valid(&[0xED, 0xA0, 0xBD, 0xED, 0xBA, 0x9A]));
        assert!(is_valid(&[0xED, 0xA0, 0xBD, b'x', 0xED, 0xBA, 0x9A]));
        assert!(!is_valid(&[0xFF]));
        // Repaired to the character the two halves make.
        assert_eq!(
            &*sanitize(&[0xED, 0xA0, 0xBD, 0xED, 0xBA, 0x9A]),
            "\u{1F69A}".as_bytes()
        );
        assert_eq!(&*sanitize(b"a\xFFb"), "a\u{FFFD}b".as_bytes());
    }

    #[test]
    fn folding() {
        assert!(eq_ignore_case("ÉTÉ.TXT".as_bytes(), "été.txt".as_bytes()));
        assert!(eq_ignore_case(b"A\xED\xA0\x80", b"a\xED\xA0\x80"));
        assert!(!eq_ignore_case(b"a", b"b"));
    }

    proptest! {
        #[test]
        fn utf16_round_trip(units in proptest::collection::vec(prop_oneof![any::<u16>(), 0xD700u16..0xE100, 0u16..0x80], 0..40)) {
            there_and_back(&units);
        }

        #[test]
        fn any_bytes_can_be_repaired(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
            prop_assert!(is_valid(&sanitize(&bytes)));
        }
    }
}
