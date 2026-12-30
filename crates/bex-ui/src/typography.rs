//! The type ramp of `docs/design/design-language.md` section 5.
//!
//! Six styles, each with one method on every styled element: `div().type_list(&theme)`. A control names the
//! style; it never sets a family, a size or a weight by itself.

use gpui::{
    App, Font, FontFallbacks, FontFeatureTag, FontFeatures, FontWeight, Pixels, SharedString,
    Styled, TextRun, Window, black, font, px,
};

/// Segoe UI Variable has three optical cuts. Bex names the cut, because GPUI does not choose one by size.
const SMALL: &str = "Segoe UI Variable Small";
const TEXT: &str = "Segoe UI Variable Text";
const DISPLAY: &str = "Segoe UI Variable Display";
const MONO: &str = "Cascadia Mono";
const ICONS: &str = "Segoe Fluent Icons";

/// Windows 10 has none of the above.
const OLD_UI: &str = "Segoe UI";
const OLD_MONO: &str = "Consolas";
const OLD_ICONS: &str = "Segoe MDL2 Assets";

/// The fonts Bex uses, resolved against what is installed.
#[derive(Clone, Debug, PartialEq)]
pub struct Fonts {
    /// 12 px text: rows, tabs, the navigation pane, the address, the status bar, tooltips.
    pub small: Font,
    /// 14 px text: menus, dialogs, settings, buttons, empty states.
    pub text: Font,
    /// 20 px text: dialog titles and headlines.
    pub display: Font,
    /// The terminal and text previews.
    pub mono: Font,
    /// Segoe Fluent Icons, or Segoe MDL2 Assets on Windows 10. Use [`crate::Icon`] instead of this.
    pub icons: Font,
    /// Settings > Accessibility > Text size, from 1 to 2.25. The `type_*` methods multiply by it.
    pub scale: f32,
}

impl Fonts {
    /// Whether icons are drawn with the font of Windows 10, because this PC has no Segoe Fluent Icons.
    pub(crate) fn has_old_icons(&self) -> bool {
        self.icons.family.as_ref() == OLD_ICONS
    }

    /// Finds the fonts. It asks for each family by name, which is much cheaper than listing every font.
    pub fn resolve(cx: &App) -> Self {
        let text_system = cx.text_system();
        let first = |family: &'static str, fallback: &'static str| {
            let wanted = font(family);
            let found = text_system.get_font_for_id(text_system.resolve_font(&wanted));
            if found.is_some_and(|found| found.family.as_ref() == family) {
                wanted
            } else if cfg!(target_os = "windows") {
                font(fallback)
            } else {
                // Development on the Mac. The layout is right, the letters are the Mac's.
                font(".SystemUIFont")
            }
        };
        let mut icons = first(ICONS, OLD_ICONS);
        icons.fallbacks = Some(FontFallbacks::from_fonts(vec![OLD_ICONS.into()]));
        Self {
            small: first(SMALL, OLD_UI),
            text: first(TEXT, OLD_UI),
            display: first(DISPLAY, OLD_UI),
            mono: first(MONO, OLD_MONO),
            icons,
            scale: 1.,
        }
    }
}

/// One line of the type ramp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeStyle {
    /// Font size.
    pub size: Pixels,
    /// Line height.
    pub line_height: Pixels,
    /// Font weight.
    pub weight: FontWeight,
}

impl TypeStyle {
    /// This style at the text size of Windows, [`Fonts::scale`]. Only for code that shapes text itself, such as the
    /// terminal; the `type_*` methods do it on their own.
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            size: self.size * scale,
            line_height: (self.line_height * scale).round(),
            weight: self.weight,
        }
    }
}

/// Rows, navigation pane, tabs, column headers, address, status bar, tooltips, accelerators.
pub const LIST: TypeStyle = style(12., 16., FontWeight::NORMAL);
/// Group headers and other labels inside 12 px content.
pub const GROUP_LABEL: TypeStyle = style(12., 16., FontWeight::SEMIBOLD);
/// Menus, dialogs, settings, text boxes, buttons, empty states.
pub const BODY: TypeStyle = style(14., 20., FontWeight::NORMAL);
/// Preview and Quick Look title, section names on Home and in Settings.
pub const BODY_STRONG: TypeStyle = style(14., 20., FontWeight::SEMIBOLD);
/// Dialog titles, the Storage headline.
pub const SUBTITLE: TypeStyle = style(20., 28., FontWeight::SEMIBOLD);
/// Terminal tab and text preview only.
pub const TERMINAL: TypeStyle = style(13., 18., FontWeight::NORMAL);

const fn style(size: f32, line_height: f32, weight: FontWeight) -> TypeStyle {
    TypeStyle {
        size: px(size),
        line_height: px(line_height),
        weight,
    }
}

/// The type ramp as methods on every styled element.
pub trait TypeExt: Styled + Sized {
    /// [`LIST`]: 12 / 16 regular.
    fn type_list(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.small, LIST.scaled(fonts.scale))
    }

    /// [`GROUP_LABEL`]: 12 / 16 semibold.
    fn type_group_label(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.small, GROUP_LABEL.scaled(fonts.scale))
    }

    /// [`BODY`]: 14 / 20 regular.
    fn type_body(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.text, BODY.scaled(fonts.scale))
    }

    /// [`BODY_STRONG`]: 14 / 20 semibold.
    fn type_body_strong(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.text, BODY_STRONG.scaled(fonts.scale))
    }

    /// [`SUBTITLE`]: 20 / 28 semibold.
    fn type_subtitle(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.display, SUBTITLE.scaled(fonts.scale))
    }

    /// [`TERMINAL`]: 13 / 18, fixed width.
    fn type_terminal(self, fonts: &Fonts) -> Self {
        apply(self, &fonts.mono, TERMINAL.scaled(fonts.scale))
    }

    /// Digits of equal width, for numbers in columns, meters and the status bar. File names keep the font's
    /// normal digits.
    fn tabular_digits(self) -> Self {
        self.font_features(FontFeatures::new([(TABULAR_DIGITS, 1)]))
    }
}

impl<E: Styled> TypeExt for E {}

const TABULAR_DIGITS: FontFeatureTag = FontFeatureTag::expect_valid(*b"tnum");

fn apply<E: Styled>(element: E, family: &Font, style: TypeStyle) -> E {
    element
        .font(family.clone())
        .font_weight(style.weight)
        .text_size(style.size)
        .line_height(style.line_height)
}

/// How wide a text of the [`GROUP_LABEL`] style is, for the keys that are drawn on the card of the first start.
pub fn label_text_width(text: &SharedString, fonts: &Fonts, window: &Window) -> Pixels {
    let font = Font {
        weight: GROUP_LABEL.weight,
        ..fonts.small.clone()
    };
    text_width(text, &font, GROUP_LABEL.scaled(fonts.scale), window)
}

/// How wide a text of the [`LIST`] style is, for bars that decide what fits before they are laid out.
///
/// GPUI keeps shaped lines from one frame to the next, so asking for the same text again costs next to nothing.
pub fn list_text_width(text: &SharedString, fonts: &Fonts, window: &Window) -> Pixels {
    text_width(text, &fonts.small, LIST.scaled(fonts.scale), window)
}

/// How many lines a text takes when it is wrapped at `width`, for what decides before it is laid out whether there is room.
pub fn wrapped_lines(
    text: &SharedString,
    font: &Font,
    style: TypeStyle,
    width: Pixels,
    window: &Window,
) -> usize {
    let font = Font {
        weight: style.weight,
        ..font.clone()
    };
    let run = run_of(text, &font);
    window
        .text_system()
        .shape_text(text.clone(), style.size, &[run], Some(width), None)
        .map_or(1, |lines| {
            lines
                .iter()
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum()
        })
}

/// The same for the [`BODY`] style, for buttons.
pub(crate) fn body_text_width(text: &SharedString, fonts: &Fonts, window: &Window) -> Pixels {
    text_width(text, &fonts.text, BODY.scaled(fonts.scale), window)
}

pub(crate) fn text_width(
    text: &SharedString,
    font: &Font,
    style: TypeStyle,
    window: &Window,
) -> Pixels {
    window
        .text_system()
        .shape_line(text.clone(), style.size, &[run_of(text, font)], None)
        .width()
        .ceil()
}

fn run_of(text: &SharedString, font: &Font) -> TextRun {
    TextRun {
        len: text.len(),
        font: font.clone(),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Joins a name and a shortcut the way tooltips show them: "Refresh (F5)".
pub fn with_shortcut(name: &str, shortcut: Option<&str>) -> SharedString {
    match shortcut {
        Some(shortcut) => format!("{name} ({shortcut})").into(),
        None => name.to_owned().into(),
    }
}
