//! The fonts installed on this system, by name, for drawings that contain text.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use skrifa::{FontRef, MetadataProvider};

/// One face in a font file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    /// The file.
    pub file: PathBuf,
    /// Which font of a collection.
    pub index: u32,
}

/// What text without a font is drawn with.
pub const DEFAULT: &str = if cfg!(windows) { "Segoe UI" } else { "Arial" };
/// For `serif`.
pub const SERIF: &str = "Times New Roman";
/// For `monospace`.
pub const MONOSPACE: &str = if cfg!(windows) {
    "Consolas"
} else {
    "Courier New"
};

/// Fonts to look in for letters that the wanted one doesn't have, in this order.
const FALLBACKS: &[&str] = &[
    "Segoe UI",
    "Arial",
    "Microsoft YaHei",
    "Yu Gothic Regular",
    "MS Gothic",
    "Malgun Gothic",
    "Nirmala UI",
    "Leelawadee UI",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Arial Unicode",
];

/// Full names in lower case, as Windows lists them: `segoe ui bold italic`. Asked once; a font installed later is
/// found after the next start.
fn installed() -> &'static HashMap<String, Face> {
    static ALL: OnceLock<HashMap<String, Face>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = HashMap::new();
        for (name, file) in list() {
            // `Cambria & Cambria Math (TrueType)`: the fonts of a collection, in order.
            let name = name.split(" (").next().unwrap_or_default();
            for (index, name) in name.split(" & ").enumerate() {
                let face = Face {
                    file: file.clone(),
                    index: index as u32,
                };
                all.insert(name.trim().to_lowercase(), face);
            }
        }
        all
    })
}

#[cfg(windows)]
fn list() -> Vec<(String, PathBuf)> {
    crate::win::fonts::installed()
}

#[cfg(not(windows))]
fn list() -> Vec<(String, PathBuf)> {
    let folders = ["/System/Library/Fonts/Supplemental", "/Library/Fonts"];
    let files = folders.iter().filter_map(|f| std::fs::read_dir(f).ok());
    files
        .flatten()
        .filter_map(|file| {
            let path = file.ok()?.path();
            Some((path.file_stem()?.to_str()?.to_owned(), path))
        })
        .collect()
}

/// The face for a family, or the closest one it has.
pub fn find(family: &str, bold: bool, italic: bool) -> Option<Face> {
    let family = family.to_lowercase();
    let styles: &[&str] = match (bold, italic) {
        (true, true) => &[" bold italic", " bold", " italic", ""],
        (true, false) => &[" bold", " semibold", ""],
        (false, true) => &[" italic", ""],
        (false, false) => &["", " regular"],
    };
    styles
        .iter()
        .find_map(|style| installed().get(&format!("{family}{style}")))
        .cloned()
}

/// A face that has a letter. `read` gives the content of a face's file: this looks into several, and is asked for one
/// letter after the other.
pub fn find_for(c: char, read: impl Fn(&Face) -> Option<Arc<Vec<u8>>>) -> Option<Face> {
    FALLBACKS
        .iter()
        .filter_map(|name| installed().get(&name.to_lowercase()))
        .find(|face| {
            let Some(bytes) = read(face) else {
                return false;
            };
            FontRef::from_index(&bytes, face.index).is_ok_and(|font| {
                font.charmap()
                    .map(c)
                    .is_some_and(|glyph| glyph.to_u32() != 0)
            })
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_common_fonts() {
        let Some(arial) = find("arial", false, false) else {
            return; // a machine without fonts, such as a build server
        };
        let bold = find("Arial", true, false).unwrap();
        assert_ne!(arial, bold);
        assert!(find("No Such Font", false, false).is_none());
        let read = |face: &Face| std::fs::read(&face.file).ok().map(Arc::new);
        assert!(find_for('ש', read).is_some());
    }
}
