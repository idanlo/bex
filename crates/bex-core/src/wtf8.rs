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

/// The longest start of the name that takes at most `units` UTF-16 units and doesn't split a character.
pub(crate) fn cut(bytes: &[u8], units: usize) -> &[u8] {
    let (mut at, mut left) = (0, units);
    while at < bytes.len() {
        let (c, len) = first_char(&bytes[at..]);
        let takes = 1 + (c > 0xFFFF) as usize;
        if takes > left {
            break;
        }
        (at, left) = (at + len, left - takes);
    }
    &bytes[..at]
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

/// Appends the name with letters in lower case, for looking things up by extension. Lone surrogates stay as they are.
///
/// Not for asking whether two names are the same file: see [`upcased`].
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

/// The number of the first character and the bytes it takes. A lone surrogate comes out as its own number. Doesn't
/// check that the rest is well-formed, so it costs the same for a short name and a long one.
///
/// `bytes` must not be empty. Bytes that start no character come out as U+FFFD, one at a time.
fn first_char(bytes: &[u8]) -> (u32, usize) {
    let tail = |at: usize| bytes.get(at).map_or(0, |b| *b as u32 & 0x3F);
    let first = bytes[0] as u32;
    let (c, len) = match first {
        0..0x80 => (first, 1),
        0xC0..0xE0 => ((first & 0x1F) << 6 | tail(1), 2),
        0xE0..0xF0 => ((first & 0x0F) << 12 | tail(1) << 6 | tail(2), 3),
        0xF0..0xF8 => (
            (first & 0x07) << 18 | tail(1) << 12 | tail(2) << 6 | tail(3),
            4,
        ),
        _ => (0xFFFD, 1),
    };
    (c, len.min(bytes.len()))
}

/// NTFS's own table of upper-case letters outside ASCII: first and last letter, the step between them, and what to add.
///
/// It is not Unicode's, and so not Rust's either, whose tables also grow with every release. NTFS leaves out letters
/// whose upper case is not theirs alone, such as the long s, the final sigma and the dotless i, so files that differ
/// in nothing but one of these can be in one folder. Read with `RtlUpcaseUnicodeChar` for every character on Windows
/// 11 26100. A test in `bex-platform` compares it with the Windows it runs on.
#[rustfmt::skip]
const NTFS_UPPER: [(u16, u16, u8, i32); 133] = [
    (0x00E0, 0x00F6, 1, -32), (0x00F8, 0x00FE, 1, -32), (0x00FF, 0x00FF, 1, 121), (0x0101, 0x012F, 2, -1),
    (0x0133, 0x0137, 2, -1), (0x013A, 0x0148, 2, -1), (0x014B, 0x0177, 2, -1), (0x017A, 0x017E, 2, -1),
    (0x0180, 0x0180, 1, 195), (0x0183, 0x0185, 2, -1), (0x0188, 0x0188, 1, -1), (0x018C, 0x018C, 1, -1),
    (0x0192, 0x0192, 1, -1), (0x0195, 0x0195, 1, 97), (0x0199, 0x0199, 1, -1), (0x019A, 0x019A, 1, 163),
    (0x019E, 0x019E, 1, 130), (0x01A1, 0x01A5, 2, -1), (0x01A8, 0x01A8, 1, -1), (0x01AD, 0x01AD, 1, -1),
    (0x01B0, 0x01B0, 1, -1), (0x01B4, 0x01B6, 2, -1), (0x01B9, 0x01B9, 1, -1), (0x01BD, 0x01BD, 1, -1),
    (0x01BF, 0x01BF, 1, 56), (0x01C6, 0x01C6, 1, -2), (0x01C9, 0x01C9, 1, -2), (0x01CC, 0x01CC, 1, -2),
    (0x01CE, 0x01DC, 2, -1), (0x01DD, 0x01DD, 1, -79), (0x01DF, 0x01EF, 2, -1), (0x01F3, 0x01F3, 1, -2),
    (0x01F5, 0x01F5, 1, -1), (0x01F9, 0x021F, 2, -1), (0x0223, 0x0233, 2, -1), (0x023C, 0x023C, 1, -1),
    (0x0242, 0x0242, 1, -1), (0x0247, 0x024F, 2, -1), (0x0250, 0x0250, 1, 10783), (0x0251, 0x0251, 1, 10780),
    (0x0253, 0x0253, 1, -210), (0x0254, 0x0254, 1, -206), (0x0256, 0x0257, 1, -205), (0x0259, 0x0259, 1, -202),
    (0x025B, 0x025B, 1, -203), (0x0260, 0x0260, 1, -205), (0x0263, 0x0263, 1, -207), (0x0268, 0x0268, 1, -209),
    (0x0269, 0x0269, 1, -211), (0x026B, 0x026B, 1, 10743), (0x026F, 0x026F, 1, -211), (0x0271, 0x0271, 1, 10749),
    (0x0272, 0x0272, 1, -213), (0x0275, 0x0275, 1, -214), (0x027D, 0x027D, 1, 10727), (0x0280, 0x0280, 1, -218),
    (0x0283, 0x0283, 1, -218), (0x0288, 0x0288, 1, -218), (0x0289, 0x0289, 1, -69), (0x028A, 0x028B, 1, -217),
    (0x028C, 0x028C, 1, -71), (0x0292, 0x0292, 1, -219), (0x0371, 0x0373, 2, -1), (0x0377, 0x0377, 1, -1),
    (0x037B, 0x037D, 1, 130), (0x03AC, 0x03AC, 1, -38), (0x03AD, 0x03AF, 1, -37), (0x03B1, 0x03C1, 1, -32),
    (0x03C3, 0x03CB, 1, -32), (0x03CC, 0x03CC, 1, -64), (0x03CD, 0x03CE, 1, -63), (0x03D7, 0x03D7, 1, -8),
    (0x03D9, 0x03EF, 2, -1), (0x03F2, 0x03F2, 1, 7), (0x03F8, 0x03F8, 1, -1), (0x03FB, 0x03FB, 1, -1),
    (0x0430, 0x044F, 1, -32), (0x0450, 0x045F, 1, -80), (0x0461, 0x0481, 2, -1), (0x048B, 0x04BF, 2, -1),
    (0x04C2, 0x04CE, 2, -1), (0x04CF, 0x04CF, 1, -15), (0x04D1, 0x0523, 2, -1), (0x0561, 0x0586, 1, -48),
    (0x1D79, 0x1D79, 1, 35332), (0x1D7D, 0x1D7D, 1, 3814), (0x1E01, 0x1E95, 2, -1), (0x1EA1, 0x1EFF, 2, -1),
    (0x1F00, 0x1F07, 1, 8), (0x1F10, 0x1F15, 1, 8), (0x1F20, 0x1F27, 1, 8), (0x1F30, 0x1F37, 1, 8),
    (0x1F40, 0x1F45, 1, 8), (0x1F51, 0x1F57, 2, 8), (0x1F60, 0x1F67, 1, 8), (0x1F70, 0x1F71, 1, 74),
    (0x1F72, 0x1F75, 1, 86), (0x1F76, 0x1F77, 1, 100), (0x1F78, 0x1F79, 1, 128), (0x1F7A, 0x1F7B, 1, 112),
    (0x1F7C, 0x1F7D, 1, 126), (0x1F80, 0x1F87, 1, 8), (0x1F90, 0x1F97, 1, 8), (0x1FA0, 0x1FA7, 1, 8),
    (0x1FB0, 0x1FB1, 1, 8), (0x1FB3, 0x1FB3, 1, 9), (0x1FC3, 0x1FC3, 1, 9), (0x1FD0, 0x1FD1, 1, 8),
    (0x1FE0, 0x1FE1, 1, 8), (0x1FE5, 0x1FE5, 1, 7), (0x1FF3, 0x1FF3, 1, 9), (0x214E, 0x214E, 1, -28),
    (0x2170, 0x217F, 1, -16), (0x2184, 0x2184, 1, -1), (0x24D0, 0x24E9, 1, -26), (0x2C30, 0x2C5E, 1, -48),
    (0x2C61, 0x2C61, 1, -1), (0x2C65, 0x2C65, 1, -10795), (0x2C66, 0x2C66, 1, -10792), (0x2C68, 0x2C6C, 2, -1),
    (0x2C73, 0x2C73, 1, -1), (0x2C76, 0x2C76, 1, -1), (0x2C81, 0x2CE3, 2, -1), (0x2D00, 0x2D25, 1, -7264),
    (0xA641, 0xA65F, 2, -1), (0xA663, 0xA66D, 2, -1), (0xA681, 0xA697, 2, -1), (0xA723, 0xA72F, 2, -1),
    (0xA733, 0xA76F, 2, -1), (0xA77A, 0xA77C, 2, -1), (0xA77F, 0xA787, 2, -1), (0xA78C, 0xA78C, 1, -1),
    (0xFF41, 0xFF5A, 1, -32),
];

/// The upper case of a character as NTFS sees it. Always one character for one, and none outside the first 65,536.
fn upcase(c: u32) -> u32 {
    if c < 0x80 {
        return (c as u8).to_ascii_uppercase() as u32;
    }
    let Ok(unit) = u16::try_from(c) else { return c };
    let at = NTFS_UPPER.partition_point(|&(_, last, ..)| last < unit);
    match NTFS_UPPER.get(at) {
        Some(&(first, _, step, add)) if first <= unit && (unit - first) % step as u16 == 0 => {
            c.wrapping_add_signed(add)
        }
        _ => c,
    }
}

/// The name in upper case, as NTFS compares it: two names are the same file exactly when these bytes are equal.
pub(crate) fn upcased(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_ascii() {
        return bytes.to_ascii_uppercase();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let (c, len) = first_char(&bytes[at..]);
        match char::from_u32(upcase(c)) {
            Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            None => out.extend_from_slice(&bytes[at..at + len]),
        }
        at += len;
    }
    out
}

/// Whether NTFS takes both for the same name.
pub(crate) fn eq_ignore_case(mut a: &[u8], mut b: &[u8]) -> bool {
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        let (used_a, used_b) = if x < 0x80 && y < 0x80 {
            if !x.eq_ignore_ascii_case(&y) {
                return false;
            }
            (1, 1)
        } else {
            let ((x, used_a), (y, used_b)) = (first_char(a), first_char(b));
            if x != y && upcase(x) != upcase(y) {
                return false;
            }
            (used_a, used_b)
        };
        (a, b) = (&a[used_a..], &b[used_b..]);
    }
    a.is_empty() && b.is_empty()
}

/// Letters with an accent, by what is left without it. A dot: the character stays as it is.
const LATIN: &[u8; 400] = b"\
................................aaaaaa.ceeeeiiii.nooooo..uuuuy.y\
.a.a.a.c.c.c.c.d...e.e.e.e.e.g.g.g.g.h...i.i.i.i.....j.k..l.l.l.\
....n.n.n....o.o.o...r.r.r.s.s.s.s.t.t...u.u.u.u.u.u.w.y..z.z.z.\
.................................o..............u...............\
..............a.i.o.u.u.u.u.u..a.a.....g.k.o.o..j....g...n.a....\
.a.a.e.e.i.i.o.o.r.r.u.u.s.t...h.......a.e.o.o.o.o.y............\
................";
const LATIN_ADDITIONAL: &[u8; 256] = b"\
.a.b.b.b.c.d.d.d.d.d.e.e.e.e.e.f.g.h.h.h.h.h.i.i.k.k.k.l.l.l.l.m\
.m.m.n.n.n.n.o.o.o.o.p.p.r.r.r.r.s.s.s.s.s.t.t.t.t.u.u.u.u.u.v.v\
.w.w.w.w.w.x.x.y.z.z.zhtwy.......a.a.a.a.a.a.a.a.a.a.a.a.e.e.e.e\
.e.e.e.e.i.i.o.o.o.o.o.o.o.o.o.o.o.o.u.u.u.u.u.u.u.y.y.y.y......";
/// The same with `a e h i o u w r` for alpha, epsilon, eta, iota, omicron, upsilon, omega and rho.
const GREEK_EXTENDED: &[u8; 256] = b"\
aaaaaaaa........eeeeee..........hhhhhhhh........iiiiiiii........\
oooooo..........uuuuuuuu........wwwwwwww........aaeehhiioouuww..\
aaaaaaaa........hhhhhhhh........wwwwwwww........aaaaa.aa........\
..hhh.hh........iiii..ii........uuuurruu..........www.ww........";

/// A lower-case letter without its accent. `None` for a mark that stands on its own after its letter.
///
/// Only what people leave out when they type: accents in Latin and Greek, the dots of `ё`, points in Hebrew, vowel
/// signs and hamza in Arabic. Marks that make another letter stay, as in Japanese, Thai and the scripts of India.
fn without_accent(c: char) -> Option<char> {
    let at = |table: &[u8], first: u32| match table[(c as u32 - first) as usize] {
        b'.' => c,
        letter => letter as char,
    };
    Some(match c as u32 {
        0..0xC0 => c,
        0xC0..0x250 => at(LATIN, 0xC0),
        0x1E00..0x1F00 => at(LATIN_ADDITIONAL, 0x1E00),
        0x1F00..0x2000 => match at(GREEK_EXTENDED, 0x1F00) {
            'a' => 'α',
            'e' => 'ε',
            'h' => 'η',
            'i' => 'ι',
            'o' => 'ο',
            'u' => 'υ',
            'w' => 'ω',
            'r' => 'ρ',
            other => other,
        },
        0x3AC => 'α',
        0x3AD => 'ε',
        0x3AE => 'η',
        0x390 | 0x3AF | 0x3CA => 'ι',
        0x3CC => 'ο',
        0x3B0 | 0x3CB | 0x3CD => 'υ',
        0x3CE => 'ω',
        0x451 => 'е',
        0x622 | 0x623 | 0x625 => 'ا',
        0x624 => 'و',
        0x626 => 'ي',
        // Combining accents, Hebrew points except the marks that are punctuation, Arabic vowel signs.
        0x300..=0x36F | 0x591..=0x5BD | 0x5BF | 0x5C1 | 0x5C2 | 0x5C4 | 0x5C5 | 0x5C7 => {
            return None;
        }
        0x64B..=0x65F | 0x670 => return None,
        _ => c,
    })
}

/// Passes on the name in lower case and without accents, a character at a time, until `sink` returns false.
fn plain_chars(bytes: &[u8], mut sink: impl FnMut(&[u8]) -> bool) {
    let mut at = 0;
    while at < bytes.len() {
        let (c, len) = first_char(&bytes[at..]);
        let go_on = match char::from_u32(c) {
            Some(c) if c.is_ascii() => sink(&[c.to_ascii_lowercase() as u8]),
            Some(c) => c
                .to_lowercase()
                .filter_map(without_accent)
                .all(|c| sink(c.encode_utf8(&mut [0; 4]).as_bytes())),
            None => sink(&bytes[at..at + len]),
        };
        if !go_on {
            return;
        }
        at += len;
    }
}

/// Appends the form of a name that filters and type-ahead look in: lower case, without accents.
pub(crate) fn push_plain(bytes: &[u8], out: &mut Vec<u8>) {
    if bytes.is_ascii() {
        out.extend(bytes.iter().map(u8::to_ascii_lowercase));
        return;
    }
    plain_chars(bytes, |c| {
        out.extend_from_slice(c);
        true
    });
}

/// [`push_plain`] into a new buffer.
pub(crate) fn plain(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    push_plain(bytes, &mut out);
    out
}

/// Whether the plain form of `name` starts with `typed`, which must be in plain form already. Allocates nothing, and
/// for most names looks at one character only.
pub(crate) fn plain_starts_with(name: &[u8], typed: &[u8]) -> bool {
    let mut left = typed;
    if !left.is_empty() {
        plain_chars(name, |c| match left.strip_prefix(c) {
            Some(rest) => {
                left = rest;
                !left.is_empty()
            }
            None => false,
        });
    }
    left.is_empty()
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
        let same = |a: &str, b: &str| {
            let same = eq_ignore_case(a.as_bytes(), b.as_bytes());
            assert_eq!(same, upcased(a.as_bytes()) == upcased(b.as_bytes()));
            same
        };
        assert!(same("ÉTÉ.TXT", "été.txt") && same("ДОКУМЕНТ", "документ") && same("ᾳ", "ᾼ"));
        assert!(!same("a", "b") && !same("a", "ab") && !same("é", "éa") && !same("é", "e"));
        assert!(eq_ignore_case(b"A\xED\xA0\x80", b"a\xED\xA0\x80"));
        // Pairs that are one letter to Unicode and two files to NTFS. Each was tried in a folder on Windows 11.
        for (a, b) in [
            ("\u{212A}", "k"),
            ("\u{1E9E}", "ß"),
            ("İ", "i"),
            ("ı", "I"),
            ("\u{212B}", "å"),
            ("\u{2126}", "ω"),
            ("ǅ", "ǆ"),
            ("ǅ", "Ǆ"),
            ("ſ", "S"),
            ("µ", "Μ"),
            ("ς", "Σ"),
            ("ა", "Ა"),
        ] {
            assert!(!same(a, b), "{a} {b}");
        }
        assert!(NTFS_UPPER.is_sorted());
    }

    #[test]
    fn plain_text() {
        let plain = |s: &str| String::from_utf8(plain(s.as_bytes())).unwrap();
        assert_eq!(plain("ÀÉÎõü Çñ Ÿ ŠŽ ǚ Ệ.TXT"), "aeiou cn y sz u e.txt");
        assert_eq!(plain("Cafe\u{301}"), "cafe"); // as macOS writes it
        assert_eq!(plain("Ώρα ΐ"), "ωρα ι");
        assert_eq!(plain("Ёлка й"), "елка й");
        assert_eq!(plain("שָׁלוֹם"), "שלום");
        assert_eq!(plain("أَحمد"), "احمد");
        assert_eq!(plain("がぎ ø ß Æ 한"), "がぎ ø ß æ 한"); // other letters, not accents
        assert_eq!(plain("İ"), "i");
    }

    #[test]
    fn plain_prefixes() {
        let starts = |name: &str, typed: &str| {
            plain_starts_with(name.as_bytes(), &super::plain(typed.as_bytes()))
        };
        assert!(starts("Übersicht", "ub") && starts("Übersicht", "ÜB") && starts("uber", "ü"));
        assert!(starts("e\u{301}te\u{301}", "ete") && !starts("ete", "etes"));
        assert!(starts("חשבונית", "חש") && !starts("חשבונית", "שב"));
        assert!(starts("", "") && starts("a", "") && !starts("", "a"));
        assert!(plain_starts_with(b"\xED\xA0\x80x", b"\xED\xA0\x80"));
    }

    proptest! {
        #[test]
        fn utf16_round_trip(units in proptest::collection::vec(prop_oneof![any::<u16>(), 0xD700u16..0xE100, 0u16..0x80], 0..40)) {
            there_and_back(&units);
        }

        #[test]
        fn plain_prefixes_agree_with_plain_text(name in any::<Vec<u16>>(), len in 0usize..6) {
            let mut bytes = Vec::new();
            push_utf16(&name, &mut bytes);
            let whole = plain(&bytes);
            let mut prefix = Vec::new();
            push_utf16(&name[..len.min(name.len())], &mut prefix);
            // Half of a pair says something else than the pair.
            prop_assume!(bytes.starts_with(&prefix));
            prop_assert!(plain_starts_with(&bytes, &plain(&prefix)));
            prop_assert!(whole.starts_with(&plain(&prefix)));
            prop_assert_eq!(eq_ignore_case(&bytes, &prefix), upcased(&bytes) == upcased(&prefix));
        }

        #[test]
        fn any_bytes_can_be_repaired(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
            prop_assert!(is_valid(&sanitize(&bytes)));
        }
    }
}
