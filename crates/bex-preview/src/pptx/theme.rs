//! A theme: its colours, its two fonts, and the fills, lines and effects its styles number.

use std::sync::Arc;

use super::{
    color::{Color, Palette},
    deck::Part,
    paint::{self, Scope},
    scene::{Fill, Shadow},
    xml::El,
};

/// A font of the theme for each kind of script.
#[derive(Clone, Debug, Default, PartialEq)]
struct Fonts {
    latin: Arc<str>,
    east_asian: Arc<str>,
    complex: Arc<str>,
    /// What the theme suggests for Hebrew, used when `complex` is empty, as it is in every theme Office ships.
    hebrew: Arc<str>,
    arabic: Arc<str>,
}

/// Which of the theme's two fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    /// Headings.
    Major,
    /// Everything else.
    Minor,
}

/// Which scripts a font is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Latin,
    EastAsian,
    Complex,
}

/// A parsed theme.
pub struct Theme {
    part: Option<Arc<Part>>,
    /// The scheme's colours, not yet mapped by a master.
    pub palette: Palette,
    major: Fonts,
    minor: Fonts,
}

impl Theme {
    /// Reads a theme part. Without one, the Office theme.
    pub fn new(part: Option<Arc<Part>>) -> Theme {
        let mut theme = Theme {
            part,
            palette: Palette::default(),
            major: Fonts::default(),
            minor: Fonts::default(),
        };
        if let Some(part) = theme.part.clone() {
            let elements = part.doc.root().child("themeElements");
            if let Some(scheme) = elements.and_then(|el| el.child("clrScheme")) {
                theme.palette.read_scheme(scheme);
            }
            let fonts = |name| {
                elements
                    .and_then(|el| el.path(&["fontScheme", name]))
                    .map(fonts)
                    .unwrap_or_default()
            };
            theme.major = fonts("majorFont");
            theme.minor = fonts("minorFont");
        }
        theme
    }

    /// The font behind a name. `+mj-lt`, `+mn-cs` and so on lead to the theme; other names are fonts already.
    pub fn font(&self, name: &str) -> Arc<str> {
        let Some(reference) = name.strip_prefix('+') else {
            return name.into();
        };
        let which = if reference.starts_with("mj") {
            Which::Major
        } else {
            Which::Minor
        };
        let script = match reference.rsplit('-').next() {
            Some("ea") => Script::EastAsian,
            Some("cs") => Script::Complex,
            _ => Script::Latin,
        };
        self.theme_font(which, script)
    }

    /// One of the theme's fonts. Empty if the theme names none, which leaves the choice to Windows.
    pub fn theme_font(&self, which: Which, script: Script) -> Arc<str> {
        let fonts = match which {
            Which::Major => &self.major,
            Which::Minor => &self.minor,
        };
        match script {
            Script::Latin if fonts.latin.is_empty() => "Calibri".into(),
            Script::Latin => fonts.latin.clone(),
            Script::EastAsian => fonts.east_asian.clone(),
            Script::Complex if fonts.complex.is_empty() => {
                if fonts.hebrew.is_empty() {
                    fonts.arabic.clone()
                } else {
                    fonts.hebrew.clone()
                }
            }
            Script::Complex => fonts.complex.clone(),
        }
    }

    fn style(&self, list: &str, index: usize) -> Option<(El<'_>, &Part)> {
        let part = self.part.as_deref()?;
        let list = part
            .doc
            .root()
            .path(&["themeElements", "fmtScheme", list])?;
        Some((list.children().nth(index.checked_sub(1)?)?, part))
    }

    /// The fill a `fillRef` or `bgRef` means: 1 to 3 are the theme's fills, 1001 and up its backgrounds.
    pub fn fill(&self, index: usize, color: Option<Color>, palette: &Palette) -> Fill {
        let found = match index {
            1001.. => self.style("bgFillStyleLst", index - 1000),
            _ => self.style("fillStyleLst", index),
        };
        let scope = |part| Scope {
            palette,
            part,
            placeholder: color,
        };
        found.map_or(Fill::None, |(el, part)| {
            paint::fill(el, scope(part), &Fill::None)
        })
    }

    /// The `ln` a `lnRef` means, and the part it is in.
    pub fn line(&self, index: usize) -> Option<(El<'_>, &Part)> {
        self.style("lnStyleLst", index)
    }

    /// The shadow an `effectRef` means.
    pub fn shadow(&self, index: usize, color: Option<Color>, palette: &Palette) -> Option<Shadow> {
        let (style, part) = self.style("effectStyleLst", index)?;
        let scope = Scope {
            palette,
            part,
            placeholder: color,
        };
        paint::shadow(style.child("effectLst")?, scope)
    }
}

fn fonts(el: El<'_>) -> Fonts {
    let face = |name| el.child(name).and_then(|el| el.attr("typeface"));
    let script = |script| {
        el.all("font")
            .find(|font| font.attr("script") == Some(script))
            .and_then(|font| font.attr("typeface"))
    };
    Fonts {
        latin: face("latin").unwrap_or("").into(),
        east_asian: face("ea").unwrap_or("").into(),
        complex: face("cs").unwrap_or("").into(),
        hebrew: script("Hebr").unwrap_or("").into(),
        arabic: script("Arab").unwrap_or("").into(),
    }
}
