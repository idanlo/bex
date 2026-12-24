//! Fonts that a PDF names but doesn't carry.
//!
//! hayro brings stand-ins for the fourteen fonts every PDF may count on, and they are Latin only. Windows has the real
//! ones, with Hebrew, Greek and Cyrillic in them, and fonts for Chinese, Japanese and Korean.

use std::{collections::HashSet, sync::Arc};

use hayro::{
    hayro_interpret::{
        font::{FallbackFontQuery, FontData, FontQuery, StandardFont},
        hayro_cmap::CidFamily,
    },
    hayro_syntax::{
        object::{
            Dict, Name, Stream,
            dict::keys::{BASE_FONT, RESOURCES},
        },
        page::{Page, Resources},
    },
};
use parking_lot::Mutex;

#[cfg(windows)]
use super::win::fonts as system;

type Font = (FontData, u32);
type Resolver = Arc<dyn Fn(&FontQuery) -> Option<Font> + Send + Sync>;

/// The fonts of one document whose text will be missing, by the names the document has for them.
#[derive(Default)]
pub struct Missing(Mutex<HashSet<String>>);

impl Missing {
    /// Whether a page uses one of them. hayro asks for a font once and then remembers the answer for the whole document,
    /// so the question itself doesn't say which pages it is for.
    pub fn on_page(&self, page: &Page) -> bool {
        let missing = self.0.lock();
        !missing.is_empty() && uses(page.resources(), &missing, &mut 256, 8)
    }
}

/// Looks through the fonts of a page and of the forms it draws. A page with more forms than `forms` is taken for one
/// that does: drawing it once more is better than leaving text out.
fn uses(resources: &Resources, names: &HashSet<String>, forms: &mut u32, depth: u32) -> bool {
    let font = |key: &Name| {
        let font = resources.fonts.get::<Dict>(key.as_ref());
        let name = font.and_then(|font| font.get::<Name>(BASE_FONT));
        name.is_some_and(|name| names.contains(plain(name.as_str())))
    };
    if resources.fonts.keys().any(|key| font(&key)) {
        return true;
    }
    if depth == 0 {
        return false;
    }
    resources.x_objects.keys().any(|key| {
        if *forms == 0 {
            return true;
        }
        *forms -= 1;
        let form = resources.x_objects.get::<Stream>(key.as_ref());
        let inner = form.and_then(|form| form.dict().get::<Dict>(RESOURCES));
        inner.is_some_and(|inner| uses(&Resources::new(inner), names, forms, depth - 1))
    })
}

/// A font's name without the mark of a subset: `ABCDEF+Calibri`.
fn plain(name: &str) -> &str {
    match name.split_once('+') {
        Some((mark, rest)) if mark.len() == 6 => rest,
        _ => name,
    }
}

/// Answers hayro's questions for one document. A font it has no answer for becomes one of the standard fourteen.
pub fn resolver(missing: Arc<Missing>) -> Resolver {
    Arc::new(move |query| match query {
        FontQuery::Standard(font) => Some(standard(*font)),
        FontQuery::Fallback(query) => {
            let font = usual(query).or_else(|| named(query));
            if font.is_none() {
                log::debug!("pdf: no font for {query:?}");
                // A Latin text in the wrong font can be read. The standard fonts have nothing of these scripts.
                if asian(query).is_some() {
                    let mut missing = missing.0.lock();
                    missing.extend(query.post_script_name.clone());
                }
            }
            font
        }
    })
}

/// Arial, Times New Roman and Courier New, whose files are known. Most PDFs without fonts name one of these, and asking
/// DirectWrite takes some milliseconds the first time.
fn usual(query: &FallbackFontQuery) -> Option<Font> {
    use StandardFont::*;
    let name = query.post_script_name.as_deref()?;
    let (family, style) = name.split_once(['-', ',']).unwrap_or((name, ""));
    let fonts = match family.trim_end_matches("MT").trim_end_matches("PS") {
        "Arial" => [
            Helvetica,
            HelveticaBold,
            HelveticaOblique,
            HelveticaBoldOblique,
        ],
        "TimesNewRoman" => [TimesRoman, TimesBold, TimesItalic, TimesBoldItalic],
        "CourierNew" => [Courier, CourierBold, CourierOblique, CourierBoldOblique],
        _ => return None,
    };
    let at = match style.trim_end_matches("MT") {
        "" => usize::from(query.is_bold) + 2 * usize::from(query.is_italic),
        "Bold" => 1,
        "Italic" => 2,
        "BoldItalic" => 3,
        _ => return None,
    };
    system::standard(fonts[at])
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
    fn standard_fonts_are_always_there() {
        let resolve = resolver(Arc::default());
        assert!(resolve(&FontQuery::Standard(StandardFont::Helvetica)).is_some());
    }
}
