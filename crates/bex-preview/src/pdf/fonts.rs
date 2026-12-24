//! Fonts that a PDF names but doesn't carry.
//!
//! hayro brings stand-ins for the fourteen fonts every PDF may count on, and they are Latin only. Windows has the real
//! ones, with Hebrew, Greek and Cyrillic in them, and fonts for Chinese, Japanese and Korean.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use hayro::hayro_interpret::{
    font::{FallbackFontQuery, FontData, FontQuery, StandardFont},
    hayro_cmap::CidFamily,
};

#[cfg(windows)]
use super::win::fonts as system;

type Font = (FontData, u32);
type Resolver = Arc<dyn Fn(&FontQuery) -> Option<Font> + Send + Sync>;

/// Answers hayro's questions for one document. Sets `no_font` when text will be missing for want of a font.
pub fn resolver(no_font: Arc<AtomicBool>) -> Resolver {
    Arc::new(move |query| match query {
        FontQuery::Standard(font) => Some(standard(*font)),
        FontQuery::Fallback(query) => Some(named(query).unwrap_or_else(|| {
            log::debug!("pdf: no font for {query:?}");
            // A Latin text in the wrong font can be read. Nothing we carry has these scripts.
            if asian(query).is_some() {
                no_font.store(true, Relaxed);
            }
            standard(query.pick_standard_font())
        })),
    })
}

fn standard(font: StandardFont) -> Font {
    system::standard(font).unwrap_or_else(|| font.get_font_data())
}

/// By the name in the PDF, then by its family, then any that has the script.
fn named(query: &FallbackFontQuery) -> Option<Font> {
    let names = [
        &query.post_script_name,
        &query.font_name,
        &query.font_family,
    ];
    let names = || names.into_iter().flatten();
    let style = system::Style {
        weight: if query.is_bold {
            query.font_weight.max(700)
        } else {
            query.font_weight.clamp(100, 600)
        },
        italic: query.is_italic,
    };
    names()
        .find_map(|name| system::by_postscript_name(name))
        .or_else(|| names().find_map(|name| system::by_family(&family_of(name), style)))
        .or_else(|| {
            let families = asian(query)?;
            let serif = query.is_serif || names().any(|name| looks_serif(name));
            let (first, second) = if serif {
                (families.1, families.0)
            } else {
                families
            };
            let mut all = first.iter().chain(second);
            all.find_map(|family| system::by_family(family, style))
        })
}

/// `Calibri-BoldItalic` and `Calibri,Bold` are both of the family `Calibri`. PostScript names have no spaces, so
/// `SegoeUI` gets its space back; DirectWrite compares families letter by letter.
fn family_of(name: &str) -> String {
    let family = name.split(['-', ',']).next().unwrap_or(name);
    let family = family.strip_suffix("MT").unwrap_or(family);
    let family = family.strip_suffix("PS").unwrap_or(family);
    let mut spaced = String::with_capacity(family.len() + 4);
    let mut before = ' ';
    let mut letters = family.chars().peekable();
    while let Some(c) = letters.next() {
        let word = c.is_uppercase()
            && before != ' '
            && (before.is_lowercase()
                || before.is_uppercase() && letters.peek().is_some_and(|next| next.is_lowercase()));
        if word {
            spaced.push(' ');
        }
        spaced.push(c);
        before = c;
    }
    spaced
}

fn looks_serif(name: &str) -> bool {
    [
        "Min", "Song", "Sung", "Ming", "Myeongjo", "Myungjo", "Batang", "明朝", "宋", "Serif",
    ]
    .iter()
    .any(|part| name.contains(part))
}

type Families = &'static [&'static str];

/// Families that have the characters of an East Asian collection, plain ones and ones with serifs. All but the last of
/// each list come with Windows 11 in every language; the others with the language's fonts.
fn asian(query: &FallbackFontQuery) -> Option<(Families, Families)> {
    Some(match query.character_collection.as_ref()?.family {
        CidFamily::AdobeJapan1 => (
            &["Yu Gothic", "MS Gothic", "Meiryo"],
            &["Yu Mincho", "MS Mincho"],
        ),
        CidFamily::AdobeGB1 => (&["Microsoft YaHei"], &["SimSun", "NSimSun", "FangSong"]),
        CidFamily::AdobeCNS1 => (
            &["Microsoft JhengHei"],
            &["PMingLiU", "MingLiU", "MingLiU-ExtB"],
        ),
        CidFamily::AdobeKorea1 => (&["Malgun Gothic", "Gulim"], &["Batang"]),
        _ => return None,
    })
}

/// No fonts of the system elsewhere: tests see the same everywhere, and nobody uses Bex there.
#[cfg(not(windows))]
mod system {
    use super::{Font, StandardFont};

    #[derive(Clone, Copy)]
    #[allow(dead_code)] // read on Windows
    pub struct Style {
        pub weight: u32,
        pub italic: bool,
    }

    pub fn standard(_: StandardFont) -> Option<Font> {
        None
    }

    pub fn by_postscript_name(_: &str) -> Option<Font> {
        None
    }

    pub fn by_family(_: &str, _: Style) -> Option<Font> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_from_postscript_names() {
        for (name, family) in [
            ("Calibri-BoldItalic", "Calibri"),
            ("Calibri,Bold", "Calibri"),
            ("SegoeUI-Semibold", "Segoe UI"),
            ("TimesNewRomanPSMT", "Times New Roman"),
            ("ArialMT", "Arial"),
            ("MS-Gothic", "MS"),
            ("Yu Gothic", "Yu Gothic"),
        ] {
            assert_eq!(family_of(name), family);
        }
    }

    #[test]
    fn missing_scripts_are_reported() {
        let no_font = Arc::new(AtomicBool::new(false));
        let resolve = resolver(no_font.clone());
        assert!(resolve(&FontQuery::Standard(StandardFont::Helvetica)).is_some());
        assert!(resolve(&FontQuery::Fallback(FallbackFontQuery::default())).is_some());
        assert!(!no_font.load(Relaxed));
    }
}
