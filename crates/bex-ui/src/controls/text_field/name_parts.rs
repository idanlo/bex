//! The two parts of a file's name that Rename treats apart.

use std::ops::Range;

/// The name without its extension, as Windows splits it. For `report.pdf` that is `report`.
///
/// Everything counts as the name when there is no extension, when there is nothing before it (`.gitignore`), and when
/// what follows the last dot has a space in it (`1. Introduction`).
///
/// ```
/// use bex_ui::name_without_extension;
///
/// assert_eq!(&"photos.tar.gz"[name_without_extension("photos.tar.gz")], "photos.tar");
/// ```
pub fn name_without_extension(name: &str) -> Range<usize> {
    let end = name
        .rfind('.')
        .filter(|dot| *dot > 0 && *dot + 1 < name.len() && !name[*dot..].contains(' '))
        .unwrap_or(name.len());
    0..end
}

/// What F2 selects next while a name is edited: the name, then its extension, then both, then the name again.
pub(super) fn next_part(text: &str, selection: &Range<usize>) -> Range<usize> {
    let name = name_without_extension(text);
    let all = 0..text.len();
    if name == all {
        return all;
    }
    // Behind the dot.
    let extension = name.end + 1..text.len();
    if *selection == name {
        extension
    } else if *selection == extension {
        all
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_split_as_windows_splits_them() {
        for (name, expected) in [
            ("report.pdf", "report"),
            ("photos.tar.gz", "photos.tar"),
            ("README", "README"),
            (".gitignore", ".gitignore"),
            ("1. Introduction", "1. Introduction"),
            ("ends with a dot.", "ends with a dot."),
            ("שלום.txt", "שלום"),
            ("", ""),
        ] {
            assert_eq!(&name[name_without_extension(name)], expected, "{name}");
        }
    }

    #[test]
    fn f2_goes_through_the_parts() {
        let name = "report.pdf";
        let mut selection = name_without_extension(name);
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(&name[selection.clone()]);
            selection = next_part(name, &selection);
        }
        assert_eq!(seen, ["report", "pdf", "report.pdf", "report"]);
        assert_eq!(next_part(name, &(3..3)), 0..6, "from a caret to the name");
        assert_eq!(next_part("README", &(0..6)), 0..6);
    }
}
