//! Which installed font stands for a name in the deck.
//!
//! Decks name fonts in the old Windows way, one name for up to four faces: "Calibri Light", "Arial Black", "Segoe UI
//! Semibold". DirectWrite groups by family and weight, so such a name is looked up through its GDI table. A font that
//! is not installed is replaced by one of similar shape and width, so that lines break about where they should.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use windows::Win32::Graphics::{
    DirectWrite::{
        DWRITE_FONT_STRETCH, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE,
        DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, IDWriteFactory, IDWriteFont,
        IDWriteFontCollection, IDWriteGdiInterop,
    },
    Gdi::{DEFAULT_CHARSET, LOGFONTW},
};
use windows_core::{BOOL, HSTRING, Result, w};

/// A font as DirectWrite selects it.
#[derive(Clone, Debug)]
pub struct Face {
    pub family: HSTRING,
    pub weight: i32,
    pub stretch: DWRITE_FONT_STRETCH,
    pub style: DWRITE_FONT_STYLE,
    /// Its characters are pictures at codes of their own, as in Wingdings.
    pub symbol: bool,
    /// Stands for a font that is not installed, so text may come out wider or narrower than the author saw.
    pub replaced: bool,
}

pub struct Fonts {
    installed: IDWriteFontCollection,
    gdi: IDWriteGdiInterop,
    /// By the name in the deck, in lower case.
    known: Mutex<HashMap<String, Arc<Face>>>,
}

/// More names than any deck uses. Reached only by a file made to fill memory.
const MAX_KNOWN: usize = 1024;

impl Fonts {
    pub fn new(factory: &IDWriteFactory) -> Result<Fonts> {
        let mut installed = None;
        // SAFETY: the factory is alive and `installed` outlives the call.
        unsafe {
            factory.GetSystemFontCollection(&mut installed, false)?;
            Ok(Fonts {
                installed: installed.ok_or_else(windows_core::Error::empty)?,
                gdi: factory.GetGdiInterop()?,
                known: Mutex::default(),
            })
        }
    }

    /// The font to use for a name.
    pub fn face(&self, name: &str) -> Arc<Face> {
        let key = name.trim().trim_start_matches('@').to_lowercase();
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(face) = known.get(&key) {
            return face.clone();
        }
        let face = self
            .find(&key)
            .or_else(|| {
                let face = stand_ins(&key).iter().find_map(|name| self.find(name))?;
                Some(Face {
                    replaced: true,
                    ..face
                })
            })
            .unwrap_or_else(|| Face {
                // Not installed either, but then DirectWrite falls back on its own.
                family: HSTRING::from("Segoe UI"),
                weight: DWRITE_FONT_WEIGHT_NORMAL.0,
                stretch: DWRITE_FONT_STRETCH_NORMAL,
                style: DWRITE_FONT_STYLE_NORMAL,
                symbol: false,
                replaced: true,
            });
        let face = Arc::new(face);
        if known.len() >= MAX_KNOWN {
            known.clear();
        }
        known.insert(key, face.clone());
        face
    }

    fn find(&self, name: &str) -> Option<Face> {
        if name.is_empty() {
            return None;
        }
        let family = HSTRING::from(name);
        let (mut index, mut exists) = (0, BOOL(0));
        // SAFETY: the collection is alive; the name, the index and the flag outlive the calls.
        unsafe {
            self.installed
                .FindFamilyName(&family, &mut index, &mut exists)
                .ok()?;
            if exists.as_bool() {
                let font = self
                    .installed
                    .GetFontFamily(index)
                    .and_then(|found| {
                        found.GetFirstMatchingFont(
                            DWRITE_FONT_WEIGHT_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            DWRITE_FONT_STYLE_NORMAL,
                        )
                    })
                    .ok()?;
                return Some(Face {
                    family,
                    // A family with a single heavy face (Impact) still counts as regular.
                    weight: DWRITE_FONT_WEIGHT_NORMAL.0,
                    stretch: DWRITE_FONT_STRETCH_NORMAL,
                    style: DWRITE_FONT_STYLE_NORMAL,
                    symbol: font.IsSymbolFont().as_bool(),
                    replaced: false,
                });
            }
        }
        self.find_gdi(name)
    }

    /// Looks a name up the way GDI does, where "Calibri Light" is a font of its own.
    fn find_gdi(&self, name: &str) -> Option<Face> {
        let mut wanted = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            lfWeight: 400,
            ..LOGFONTW::default()
        };
        // One place stays zero, which ends the name.
        let room = wanted.lfFaceName.len() - 1;
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.len() > room {
            return None;
        }
        wanted.lfFaceName[..units.len()].copy_from_slice(&units);
        // SAFETY: the interop object is alive and `wanted` outlives the call.
        let font = unsafe { self.gdi.CreateFontFromLOGFONT(&wanted) }.ok()?;
        Some(Face {
            family: family_of(&font)?,
            // SAFETY: plain getters of a live object.
            weight: unsafe { font.GetWeight() }.0,
            // SAFETY: as above.
            stretch: unsafe { font.GetStretch() },
            // SAFETY: as above.
            style: unsafe { font.GetStyle() },
            // SAFETY: as above.
            symbol: unsafe { font.IsSymbolFont() }.as_bool(),
            replaced: false,
        })
    }
}

fn family_of(font: &IDWriteFont) -> Option<HSTRING> {
    let (mut index, mut exists) = (0, BOOL(0));
    // SAFETY: the font is alive; the locals written to outlive the calls, and the buffer has room for the name and
    // the zero after it, as its length says.
    unsafe {
        let names = font.GetFontFamily().ok()?.GetFamilyNames().ok()?;
        names
            .FindLocaleName(w!("en-us"), &mut index, &mut exists)
            .ok()?;
        let index = if exists.as_bool() { index } else { 0 };
        let len = names.GetStringLength(index).ok()? as usize;
        let mut buffer = vec![0u16; len + 1];
        names.GetString(index, &mut buffer).ok()?;
        Some(HSTRING::from_wide(&buffer[..len]))
    }
}

/// What to use for a font that is not here, best first. All of these come with Windows 11.
fn stand_ins(name: &str) -> &'static [&'static str] {
    // Names that say it all, then families whose members differ only in weight.
    let exact: &[(&[&str], &'static [&'static str])] = &[
        (&["aptos display", "aptos", "aptos narrow"], &["Segoe UI"]),
        (
            &["helvetica", "arial narrow", "liberation sans", "arimo"],
            &["Arial"],
        ),
        (
            &["times", "liberation serif", "tinos"],
            &["Times New Roman"],
        ),
        (&["courier", "liberation mono", "cousine"], &["Courier New"]),
        (&["carlito"], &["Calibri"]),
        (&["cambria", "caladea"], &["Cambria", "Georgia"]),
        (
            &["book antiqua", "palatino", "palladio"],
            &["Palatino Linotype"],
        ),
        (&["lucida sans", "lucida grande"], &["Lucida Sans Unicode"]),
        (
            &["geneva", "bitstream vera sans", "dejavu sans"],
            &["Verdana"],
        ),
        (&["zapf dingbats", "zapfdingbats"], &["Segoe UI Symbol"]),
        // Narrow and heavy, for headlines. Anything wider breaks them into more lines.
        (
            &["bebas", "bebas neue", "oswald", "anton", "league gothic"],
            &["Impact", "Arial Black"],
        ),
    ];
    if let Some((_, instead)) = exact.iter().find(|(names, _)| names.contains(&name)) {
        return instead;
    }
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    // Hebrew faces that Windows only installs with the Hebrew language pack, or that other programs bring.
    if has(&[
        "david",
        "frankruehl",
        "frank ruehl",
        "narkisim",
        "hadassah",
        "taamey",
    ]) {
        &["Times New Roman"]
    } else if has(&[
        "gisha",
        "levenim",
        "miriam",
        "aharoni",
        "rod",
        "hebrew",
        "heebo",
        "rubik",
        "assistant",
    ]) {
        &["Arial"]
    } else if has(&[
        "gothic",
        "meiryo",
        "hiragino",
        "noto sans jp",
        "noto sans cjk jp",
    ]) && !has(&["century", "franklin", "letter", "malgun"])
    {
        &["Yu Gothic", "MS Gothic"]
    } else if has(&["mincho"]) {
        &["Yu Mincho", "MS Mincho", "Yu Gothic"]
    } else if has(&[
        "pingfang",
        "heiti",
        "dengxian",
        "noto sans sc",
        "fangsong",
        "kaiti",
        "stsong",
    ]) {
        &["Microsoft YaHei", "SimSun"]
    } else if has(&["gulim", "dotum", "batang", "nanum"]) {
        &["Malgun Gothic"]
    } else if has(&["mono", "code", "menlo", "monaco", "typewriter", "terminal"]) {
        &["Consolas", "Courier New"]
    } else if has(&["impact", "bebas", "oswald", "condensed black"]) {
        &["Impact", "Arial Black"]
    } else if has(&["black"]) {
        &["Arial Black"]
    } else if has(&["franklin gothic"]) {
        &["Franklin Gothic Medium", "Arial"]
    } else if has(&[
        "script", "hand", "brush", "cursive", "chalk", "marker", "comic",
    ]) {
        &["Segoe Print", "Comic Sans MS"]
    } else if (has(&["serif", "slab"]) && !has(&["sans"]))
        || has(&[
            "garamond",
            "baskerville",
            "bodoni",
            "bookman",
            "caslon",
            "century school",
            "constantia",
            "didot",
            "goudy",
            "lora",
            "merriweather",
            "minion",
            "perpetua",
            "playfair",
            "rockwell",
            "roman",
        ])
    {
        &["Georgia", "Times New Roman"]
    } else {
        &["Arial", "Segoe UI"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacements_keep_the_kind_of_font() {
        assert_eq!(stand_ins("aptos")[0], "Segoe UI");
        assert_eq!(stand_ins("source code pro")[0], "Consolas");
        assert_eq!(stand_ins("noto serif")[0], "Georgia");
        assert_eq!(stand_ins("noto sans")[0], "Arial");
        assert_eq!(stand_ins("david clm")[0], "Times New Roman");
        assert_eq!(stand_ins("century gothic")[0], "Arial");
        assert_eq!(stand_ins("league gothic")[0], "Impact");
        assert_eq!(stand_ins("oswald semibold")[0], "Impact");
        assert_eq!(stand_ins("lato black")[0], "Arial Black");
        assert_eq!(stand_ins("something nobody has")[0], "Arial");
    }
}
