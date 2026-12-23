//! The order of names.
//!
//! Every name is turned into bytes once, and from then on comparing two names is comparing bytes. That sorts 500,000
//! names in about 20 ms, where a comparison function that understands numbers and scripts needs 400.

use crate::{name::NameRef, wtf8};

/// Turns names into sort keys: comparing two keys byte by byte gives the order of the names.
///
/// On Windows the platform supplies one that matches File Explorer in every script. [`NaturalKeyer`] is the fallback.
/// Equal keys are allowed, for names that differ only in case for example: callers settle those by the raw name.
///
/// Keys are only comparable with keys of the same keyer in the same process. Never store them: Windows changes its
/// tables between releases.
pub trait SortKeyer: Send + Sync {
    /// Appends the key for `name` to `out`. Must not fail: a name that can't be handled gets some key.
    fn push_key(&self, name: NameRef<'_>, out: &mut Vec<u8>);
}

/// Sort keys in plain Rust, the same on every system: tests, S3 and the Mac use it.
///
/// Numbers sort by value, case is ignored, punctuation comes before digits, digits before letters and Latin letters
/// before other scripts. Close to Explorer's order for ordinary names, but not equal to it: accented letters come
/// after `z`, and hyphens count like other punctuation.
#[derive(Clone, Copy, Debug, Default)]
pub struct NaturalKeyer;

impl SortKeyer for NaturalKeyer {
    fn push_key(&self, name: NameRef<'_>, out: &mut Vec<u8>) {
        natural_key(name, out);
    }
}

/// Space and punctuation in the order Windows gives them, after the two that it nearly ignores. Each has its own value:
/// a formula that lets two share one makes names that differ look equal.
const PUNCTUATION: &[u8; 33] = b"'- !\"#$%&()*,./:;?@[\\]^_`{|}~+<=>";

const FIRST_PUNCTUATION: u8 = 0x10;
const DIGITS: u8 = 0x40;
const LETTER_A: u8 = 0x41;

/// The first key byte for each ASCII character. 0 for the ones handled apart: digits and control characters.
const ASCII: [u8; 128] = {
    let mut table = [0; 128];
    let mut i = 0;
    while i < PUNCTUATION.len() {
        table[PUNCTUATION[i] as usize] = FIRST_PUNCTUATION + i as u8;
        i += 1;
    }
    let mut letter = 0;
    while letter < 26 {
        table[(b'a' + letter) as usize] = LETTER_A + letter;
        table[(b'A' + letter) as usize] = LETTER_A + letter;
        letter += 1;
    }
    table
};

/// Appends the key described at [`NaturalKeyer`].
pub fn natural_key(name: NameRef<'_>, out: &mut Vec<u8>) {
    let bytes = name.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte.is_ascii_digit() {
            let end = bytes[at..]
                .iter()
                .position(|b| !b.is_ascii_digit())
                .map_or(bytes.len(), |n| at + n);
            push_number(&bytes[at..end], out);
            at = end;
        } else if byte < 0x80 {
            push_ascii(byte, out);
            at += 1;
        } else {
            let end = bytes[at..]
                .iter()
                .position(|&b| b < 0x80)
                .map_or(bytes.len(), |n| at + n);
            for (text, unit) in wtf8::chunks(&bytes[at..end]) {
                for c in text.chars().flat_map(char::to_lowercase) {
                    // The Kelvin sign, for one, is a K in lower case.
                    if c.is_ascii() {
                        push_ascii(c as u8, out)
                    } else {
                        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes())
                    }
                }
                if let Some(unit) = unit {
                    wtf8::push_utf16(&[unit], out);
                }
            }
            at = end;
        }
    }
}

fn push_ascii(byte: u8, out: &mut Vec<u8>) {
    match ASCII[byte as usize] {
        0 => out.extend([1, byte]), // control characters: below everything, and still told apart
        key => out.push(key),
    }
}

/// A marker, how many digits there are without leading zeros, then the digits. Works for numbers of any length.
fn push_number(digits: &[u8], out: &mut Vec<u8>) {
    let zeros = digits
        .iter()
        .take_while(|&&d| d == b'0')
        .count()
        .min(digits.len() - 1);
    let digits = &digits[zeros..];
    out.push(DIGITS);
    match u8::try_from(digits.len()) {
        Ok(len) if len < 255 => out.push(len),
        _ => {
            out.push(255);
            out.extend((digits.len() as u32).to_be_bytes());
        }
    }
    out.extend_from_slice(digits);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name::Name;
    use proptest::prelude::*;

    fn key(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        natural_key(NameRef::new(name), &mut out);
        out
    }

    fn ordered(names: &[&str]) {
        for pair in names.windows(2) {
            assert!(
                key(pair[0]) < key(pair[1]),
                "{} should come before {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn numbers_count() {
        ordered(&["file1.txt", "file2.txt", "file10.txt", "file100.txt"]);
        ordered(&["v1.2", "v1.9", "v1.10"]);
        ordered(&["a (2)", "a (10)"]);
        ordered(&[
            "x99999999999999999999998",
            "x99999999999999999999999",
            "x100000000000000000000000",
        ]);
        ordered(&[
            &format!("x{}", "9".repeat(254)),
            &format!("x{}", "1".repeat(255)),
            &format!("x{}", "1".repeat(300)),
        ]);
        ordered(&["דוח 2", "דוח 10"]);
        assert_eq!(key("a007"), key("A7"));
        assert_eq!(key("000"), key("0"));
    }

    #[test]
    fn classes_of_characters() {
        ordered(&["-a", "(a", "_a", "1", "a", "B", "c", "z", "דוח"]);
        // What `bex-cli sortcheck --ascii` gets from Windows.
        ordered(&[
            " ", "!", "\"", "#", "$", "%", "&", "(", ")", "*", ",", ".", "/", ":", ";", "?", "@",
            "[", "\\", "]", "^", "_", "`", "{", "|", "}", "~", "+", "<", "=", ">", "0", "1", "a",
        ]);
        ordered(&["File 2 (copy).txt", "File 2.txt", "File 2a.txt"]);
        ordered(&["abc", "abcd"]);
        assert_eq!(key("Report"), key("rEPORT"));
        assert_eq!(key("ÉTÉ"), key("été"));
        assert_eq!(key("\u{212A}"), key("k"));
    }

    #[test]
    fn every_ascii_character_has_its_own_key() {
        let mut keys: Vec<_> = (1u8..128)
            .filter(|b| !b.is_ascii_uppercase())
            .map(|b| key(&(b as char).to_string()))
            .collect();
        let count = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), count);
        assert!(PUNCTUATION.iter().all(|&b| ASCII[b as usize] < DIGITS));
        let ascii_punctuation = (0x20u8..0x7F)
            .filter(|b| !b.is_ascii_alphanumeric())
            .count();
        assert_eq!(PUNCTUATION.len(), ascii_punctuation);
    }

    proptest! {
        /// Keys are equal only for names that differ in nothing but case and leading zeros.
        #[test]
        fn equal_keys_mean_equal_names(a in "[aB 0-1._()é]{0,8}", b in "[aB 0-1._()é]{0,8}") {
            let plain = |s: &str| {
                let mut out = String::new();
                for c in s.to_lowercase().chars() {
                    // Drop the zeros that lead a number.
                    let after_digit = out.ends_with(|c: char| c.is_ascii_digit());
                    if c.is_ascii_digit() && after_digit && out.ends_with('0')
                        && !out[..out.len() - 1].ends_with(|c: char| c.is_ascii_digit()) { out.pop(); }
                    out.push(c);
                }
                out
            };
            prop_assert_eq!(key(&a) == key(&b), plain(&a) == plain(&b), "{:?} {:?}", a, b);
        }

        #[test]
        fn odd_names_have_keys_too(units in proptest::collection::vec(any::<u16>(), 0..20)) {
            natural_key(Name::from_utf16(&units).as_ref(), &mut Vec::new());
        }
    }
}
