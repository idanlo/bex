//! The order of names as Explorer has it (windows-shell.md, section 2).

use std::cmp::Ordering;

use bex_core::{
    name::NameRef,
    sort::{SortKeyer, natural_key},
};
use smallvec::SmallVec;
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError, LPARAM},
        Globalization::{
            LCMAP_SORTKEY, LCMapStringEx, LINGUISTIC_IGNORECASE, SORT_DIGITSASNUMBERS,
        },
        UI::Shell::StrCmpLogicalW,
    },
    core::PCWSTR,
};

/// Sort keys from Windows, by the person's locale. Quick, and safe on any thread.
///
/// With exactly these flags the order is the one of `StrCmpLogicalW`, which Explorer uses. Keys must not be stored:
/// they change with the locale and with Windows.
pub struct WindowsKeyer;

impl SortKeyer for WindowsKeyer {
    fn push_key(&self, name: NameRef<'_>, out: &mut Vec<u8>) {
        let mut units = SmallVec::<[u16; 256]>::new();
        name.push_utf16(&mut units);
        if units.is_empty() {
            return; // Windows calls that an error
        }
        let flags = LCMAP_SORTKEY | LINGUISTIC_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
        // For a sort key Windows writes bytes and counts the room for them in bytes, although the parameter is typed as
        // UTF-16. So only the first half of this gets used. A key is two or three bytes per character.
        let mut room = SmallVec::<[u16; 1024]>::from_elem(0, 1024);
        for _ in 0..8 {
            // SAFETY: both slices are valid, and Windows takes the length of the second as less room than there is.
            let written = unsafe {
                LCMapStringEx(
                    PCWSTR::null(),
                    flags,
                    &units,
                    Some(&mut room),
                    None,
                    None,
                    LPARAM(0),
                )
            };
            if written > 0 {
                // SAFETY: every `u16` is two valid bytes, and bytes have no alignment.
                let (_, key, _) = unsafe { room.align_to::<u8>() };
                return out.extend_from_slice(&key[..written as usize]);
            }
            // SAFETY: only reads a number that belongs to this thread.
            if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
                break;
            }
            room.resize(room.len() * 2, 0);
        }
        // Not seen so far. The name still needs a place in the list.
        natural_key(name, out);
    }
}

/// `StrCmpLogicalW`, to check our sort keys against. `None` where it doesn't exist.
pub fn compare_like_explorer(a: NameRef<'_>, b: NameRef<'_>) -> Option<Ordering> {
    let zero = |name: NameRef<'_>| {
        let mut units = name.to_utf16();
        units.push(0);
        units
    };
    let (a, b) = (zero(a), zero(b));
    // SAFETY: both end with a zero.
    Some(unsafe { StrCmpLogicalW(super::pcwstr(&a), super::pcwstr(&b)) }.cmp(&0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::name::Name;
    use proptest::{collection::vec, prelude::*, sample::select};

    fn key(name: &Name) -> Vec<u8> {
        let mut out = Vec::new();
        WindowsKeyer.push_key(name.as_ref(), &mut out);
        out
    }

    /// Letters of several scripts, digits, and what people put between them.
    const PIECES: &[&str] = &[
        "a",
        "B",
        "c",
        "0",
        "1",
        "2",
        "10",
        "007",
        "9",
        " ",
        "-",
        "_",
        ".",
        "'",
        "(",
        ")",
        "!",
        "~",
        "+",
        "é",
        "e\u{301}",
        "ß",
        "א",
        "ב",
        "Привет",
        "ع",
        "日",
        "한",
        "👍",
        "٢",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(5000))]

        #[test]
        fn keys_order_like_explorer(a in vec(select(PIECES), 0..8), b in vec(select(PIECES), 0..8)) {
            let (a, b): (Name, Name) = (a.concat().as_str().into(), b.concat().as_str().into());
            let explorer = compare_like_explorer(a.as_ref(), b.as_ref()).unwrap();
            prop_assert_eq!(key(&a).cmp(&key(&b)), explorer, "{:?} {:?}", a, b);
        }

        #[test]
        fn long_and_odd_names_get_keys(units in vec(1u16.., 1..3000)) {
            prop_assert!(!key(&Name::from_utf16(&units)).is_empty());
        }
    }
}
