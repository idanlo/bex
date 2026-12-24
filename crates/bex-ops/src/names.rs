//! The names File Explorer gives to copies and to files kept next to another one.
//!
//! Measured on Windows 11 with its own copy engine, not guessed. The tests hold what it answered.

use bex_core::name::Name;

/// The longest name NTFS, exFAT and SMB take, in UTF-16 units.
const LONGEST: usize = 255;

/// The name for keeping both: `report.pdf` gives `report (2).pdf`, then `report (3).pdf`.
///
/// `attempt` starts at 1. If the name has a number already, that one counts on: `report (2).pdf` gives
/// `report (3).pdf`. A folder has no extension, so `v1.2` gives `v1.2 (2)`.
pub fn numbered(name: &Name, is_folder: bool, attempt: u32) -> Name {
    let (stem, extension) = split(name, is_folder);
    number(stem, extension, attempt)
}

/// The name for a copy in the same folder: `report - Copy.pdf`, then `report - Copy (2).pdf`.
///
/// `attempt` starts at 0.
pub fn copy_of(name: &Name, is_folder: bool, attempt: u32) -> Name {
    let (stem, extension) = split(name, is_folder);
    if attempt == 0 {
        return build(stem, b" - Copy", b"", extension);
    }
    number(&[stem, b" - Copy"].concat(), extension, attempt)
}

fn split(name: &Name, is_folder: bool) -> (&[u8], &[u8]) {
    if is_folder {
        return (name.as_bytes(), b"");
    }
    // Explorer makes ` - Copy.gitignore` out of `.gitignore`. `.gitignore - Copy` is what a person would expect.
    let (stem, extension) = name.as_ref().split_for_rename();
    (stem.as_bytes(), extension.as_bytes())
}

fn number(stem: &[u8], extension: &[u8], attempt: u32) -> Name {
    if let Some((before, number, after)) = first_number(stem)
        && let Some(next) = number.checked_add(attempt)
    {
        return build(before, format!("({next})").as_bytes(), after, extension);
    }
    let next = attempt.saturating_add(1);
    build(stem, format!(" ({next})").as_bytes(), b"", extension)
}

/// Finds the first number in parentheses, as Explorer does: `p (1) q (5)` counts on at the 1.
fn first_number(stem: &[u8]) -> Option<(&[u8], u32, &[u8])> {
    let mut from = 0;
    while let Some(open) = stem[from..].iter().position(|&b| b == b'(') {
        let start = from + open + 1;
        let digits = stem[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let end = start + digits;
        if digits > 0
            && stem.get(end) == Some(&b')')
            && let Ok(number) = String::from_utf8_lossy(&stem[start..end]).parse()
        {
            return Some((&stem[..start - 1], number, &stem[end + 1..]));
        }
        from = start;
    }
    None
}

/// Puts the parts together, and shortens the text around the new part if the name would be too long.
fn build(before: &[u8], new: &[u8], after: &[u8], extension: &[u8]) -> Name {
    let (mut before, mut after) = (before.to_vec(), after.to_vec());
    loop {
        let bytes = [&before, new, &after, extension].concat();
        let name = Name::from_wtf8(&bytes)
            .unwrap_or_else(|| Name::from(&*String::from_utf8_lossy(&bytes)));
        if name.as_ref().utf16_len() <= LONGEST {
            return name;
        }
        let shorten = if after.is_empty() {
            &mut before
        } else {
            &mut after
        };
        // One character is a lead byte and the continuation bytes after it.
        while shorten.pop().is_some_and(|b| b & 0xC0 == 0x80) {}
        if before.is_empty() {
            return name; // an extension of 250 characters: let the disk say no
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(make: fn(&Name, bool, u32) -> Name, first: u32, cases: &[(&str, bool, &[&str])]) {
        for (name, is_folder, expected) in cases {
            let name = Name::from(*name);
            for (attempt, expected) in (first..).zip(*expected) {
                assert_eq!(make(&name, *is_folder, attempt).display(), *expected);
            }
        }
    }

    #[test]
    fn copies_in_the_same_folder() {
        check(
            copy_of,
            0,
            &[
                (
                    "a.txt",
                    false,
                    &["a - Copy.txt", "a - Copy (2).txt", "a - Copy (3).txt"],
                ),
                ("noext", false, &["noext - Copy", "noext - Copy (2)"]),
                (
                    "x.tar.gz",
                    false,
                    &["x.tar - Copy.gz", "x.tar - Copy (2).gz"],
                ),
                ("v1. final", false, &["v1. final - Copy"]),
                (
                    "a - Copy.txt",
                    false,
                    &["a - Copy - Copy.txt", "a - Copy - Copy (2).txt"],
                ),
                ("dir.x", true, &["dir.x - Copy", "dir.x - Copy (2)"]),
                (
                    "a (2).txt",
                    false,
                    &["a (2) - Copy.txt", "a (3) - Copy.txt", "a (4) - Copy.txt"],
                ),
                ("a(2).txt", false, &["a(2) - Copy.txt", "a(3) - Copy.txt"]),
                (
                    "a (007).txt",
                    false,
                    &["a (007) - Copy.txt", "a (8) - Copy.txt"],
                ),
                (
                    "m (0).txt",
                    false,
                    &["m (0) - Copy.txt", "m (1) - Copy.txt"],
                ),
                (
                    "p (1) q (5).txt",
                    false,
                    &["p (1) q (5) - Copy.txt", "p (2) q (5) - Copy.txt"],
                ),
                ("dir (2)", true, &["dir (2) - Copy", "dir (3) - Copy"]),
                (
                    "a (x).txt",
                    false,
                    &["a (x) - Copy.txt", "a (x) - Copy (2).txt"],
                ),
                // Not as Explorer, on purpose. It makes " - Copy.gitignore".
                (".gitignore", false, &[".gitignore - Copy"]),
            ],
        );
    }

    #[test]
    fn keeping_both() {
        check(
            numbered,
            1,
            &[
                ("a.txt", false, &["a (2).txt", "a (3).txt"]),
                ("b (2).txt", false, &["b (3).txt", "b (4).txt"]),
                ("c - Copy.txt", false, &["c - Copy (2).txt"]),
                ("e(5).txt", false, &["e(6).txt"]),
                ("noext", false, &["noext (2)"]),
                ("v1. final", false, &["v1. final (2)"]),
                ("x.tar.gz", false, &["x.tar (2).gz"]),
                ("New folder", true, &["New folder (2)", "New folder (3)"]),
                (".gitignore", false, &[".gitignore (2)"]),
            ],
        );
    }

    #[test]
    fn numbers_that_are_none() {
        check(
            numbered,
            1,
            &[
                ("a ().txt", false, &["a () (2).txt"]),
                ("a (1.txt", false, &["a (1 (2).txt"]),
                ("a (99999999999).txt", false, &["a (99999999999) (2).txt"]),
                ("a (4294967295).txt", false, &["a (4294967295) (2).txt"]),
                ("a (x) (3).txt", false, &["a (x) (4).txt"]),
            ],
        );
    }

    #[test]
    fn long_names_are_shortened() {
        let long = Name::from(&*format!("{}.txt", "\u{1F600}".repeat(125)));
        let copy = copy_of(&long, false, 0);
        assert!(copy.as_ref().utf16_len() <= 255);
        assert!(copy.display().ends_with("\u{1F600} - Copy.txt"));

        let long = Name::from(&*format!("a (9){}", "b".repeat(250)));
        let next = numbered(&long, false, 1);
        assert_eq!(next.as_ref().utf16_len(), 255);
        assert!(next.display().starts_with("a (10)b"));

        // Nothing to shorten. The disk refuses it, which is an answer too.
        let odd = Name::from(&*format!("a.{}", "x".repeat(253)));
        assert!(numbered(&odd, false, 1).as_ref().utf16_len() > 255);
    }

    proptest::proptest! {
        #[test]
        fn never_the_same_name(name in "[a-z(). 0-9]{1,30}", folder: bool, attempt in 1u32..50) {
            let name = Name::from(&*name);
            for made in [numbered(&name, folder, attempt), copy_of(&name, folder, attempt)] {
                proptest::prop_assert!(!made.as_ref().eq_ignore_case(name.as_ref()));
            }
        }
    }
}
