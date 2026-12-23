//! Colour tokens for light and dark.
//!
//! The names are the ones in `docs/design/design-language.md` section 4 and in the mockups' `tokens.css`,
//! with underscores for hyphens: `--text-fill-color-secondary` is [`Colors::text_fill_color_secondary`].
//! They are also WinUI's names, so a search finds the same thing in all four places.

use gpui::{Hsla, Rgba};

use crate::ThemeMode;

/// A colour from a hex value and an alpha, as the design tables write them.
fn hex(rgb: u32, alpha: f32) -> Hsla {
    let channel = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    Hsla::from(Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: alpha,
    })
}

/// The accent colour chosen in Windows and the shades Windows derives from it.
///
/// Windows hands these out ready-made (`UISettings.GetColorValue`), so Bex never computes a shade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccentRamp {
    /// `UIColorType.Accent`: the colour as the person picked it.
    pub base: Hsla,
    /// `UIColorType.AccentLight2`: accent fills in dark theme.
    pub light_2: Hsla,
    /// `UIColorType.AccentLight3`: accent text in dark theme.
    pub light_3: Hsla,
    /// `UIColorType.AccentDark1`: accent fills in light theme.
    pub dark_1: Hsla,
    /// `UIColorType.AccentDark2`: accent text in light theme.
    pub dark_2: Hsla,
}

impl AccentRamp {
    /// A ramp from opaque `0xRRGGBB` values.
    pub fn from_rgb(base: u32, light_2: u32, light_3: u32, dark_1: u32, dark_2: u32) -> Self {
        Self {
            base: hex(base, 1.0),
            light_2: hex(light_2, 1.0),
            light_3: hex(light_3, 1.0),
            dark_1: hex(dark_1, 1.0),
            dark_2: hex(dark_2, 1.0),
        }
    }
}

impl Default for AccentRamp {
    /// The default blue of Windows 11, used until the system has been asked.
    fn default() -> Self {
        Self::from_rgb(0x0078D4, 0x4CC2FF, 0x99EBFF, 0x0067C0, 0x003E92)
    }
}

macro_rules! colors {
    ($($(#[$doc:meta])* $name:ident: $light:expr, $dark:expr;)*) => {
        /// Every colour a control may use, resolved for one theme and one accent colour.
        ///
        /// Get it with `cx.theme().colors`. Feature crates never write a colour literal.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Colors {
            $($(#[$doc])* pub $name: Hsla,)*

            // Accent. Follows the person's choice in Windows.
            /// WinUI `SystemAccentColor`. The accent as chosen; background of selected text.
            pub system_accent_color: Hsla,
            /// WinUI `AccentFillColorDefault`. Primary button, check, indicator pill, progress and meter fill.
            pub accent_fill_color_default: Hsla,
            /// WinUI `AccentFillColorSecondary`. Primary button, hover.
            pub accent_fill_color_secondary: Hsla,
            /// WinUI `AccentFillColorTertiary`. Primary button, pressed.
            pub accent_fill_color_tertiary: Hsla,
            /// WinUI `AccentTextFillColorPrimary`. Links, group headings that act as links.
            pub accent_text_fill_color_primary: Hsla,
            /// WinUI `AccentTextFillColorTertiary`. Link, pressed.
            pub accent_text_fill_color_tertiary: Hsla,
            /// Selected row, list has focus.
            pub bex_selection_fill: Hsla,
            /// Selected row, hover; drop target.
            pub bex_selection_fill_hover: Hsla,
            /// Selection rectangle.
            pub bex_marquee_fill: Hsla,
            /// Selection rectangle, its 1 px edge.
            pub bex_marquee_stroke: Hsla,
        }

        impl Colors {
            /// The colours of `mode` with the given accent.
            pub fn new(mode: ThemeMode, accent: &AccentRamp) -> Self {
                let dark = mode == ThemeMode::Dark;
                let (fill, text) = if dark {
                    (accent.light_2, accent.light_3)
                } else {
                    (accent.dark_1, accent.dark_2)
                };
                let pick = |light: f32, dark_value: f32| if dark { dark_value } else { light };
                Self {
                    $($name: if dark { $dark } else { $light },)*
                    system_accent_color: accent.base,
                    accent_fill_color_default: fill,
                    accent_fill_color_secondary: fill.opacity(0.9),
                    accent_fill_color_tertiary: fill.opacity(0.8),
                    accent_text_fill_color_primary: text,
                    accent_text_fill_color_tertiary: fill,
                    bex_selection_fill: fill.opacity(pick(0.12, 0.16)),
                    bex_selection_fill_hover: fill.opacity(pick(0.17, 0.22)),
                    bex_marquee_fill: fill.opacity(pick(0.10, 0.12)),
                    bex_marquee_stroke: fill.opacity(0.6),
                }
            }
        }
    };
}

colors! {

    // Text
    /// WinUI `TextFillColorPrimary`. File names, labels, headings.
    text_fill_color_primary: hex(0x000000, 0.894), hex(0xFFFFFF, 1.0);
    /// WinUI `TextFillColorSecondary`. Dates, types, sizes, column headers, accelerators, status bar.
    text_fill_color_secondary: hex(0x000000, 0.62), hex(0xFFFFFF, 0.773);
    /// WinUI `TextFillColorTertiary`. Pressed text and decoration only: 3.3:1 in light, so never the only copy of information.
    text_fill_color_tertiary: hex(0x000000, 0.447), hex(0xFFFFFF, 0.529);
    /// WinUI `TextFillColorDisabled`. Disabled text and icons.
    text_fill_color_disabled: hex(0x000000, 0.361), hex(0xFFFFFF, 0.365);
    /// WinUI `TextFillColorInverse`. Text on inverse surfaces.
    text_fill_color_inverse: hex(0xFFFFFF, 1.0), hex(0x000000, 0.894);
    /// WinUI `TextOnAccentFillColorPrimary`. Text and glyphs on accent fill.
    text_on_accent_fill_color_primary: hex(0xFFFFFF, 1.0), hex(0x000000, 1.0);
    /// WinUI `TextOnAccentFillColorSecondary`. Pressed text on accent fill.
    text_on_accent_fill_color_secondary: hex(0xFFFFFF, 0.702), hex(0x000000, 0.502);
    /// WinUI `TextOnAccentFillColorDisabled`. Disabled text on accent fill.
    text_on_accent_fill_color_disabled: hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 0.529);
    /// WinUI `TextOnAccentFillColorSelectedText`. Selected text in a field, on `system_accent_color`.
    text_on_accent_fill_color_selected_text: hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 1.0);

    // Control fill
    /// WinUI `ControlFillColorDefault`. Button, address bar, search box, combo box at rest.
    control_fill_color_default: hex(0xFFFFFF, 0.702), hex(0xFFFFFF, 0.059);
    /// WinUI `ControlFillColorSecondary`. Same, hover.
    control_fill_color_secondary: hex(0xF9F9F9, 0.502), hex(0xFFFFFF, 0.082);
    /// WinUI `ControlFillColorTertiary`. Same, pressed.
    control_fill_color_tertiary: hex(0xF9F9F9, 0.302), hex(0xFFFFFF, 0.031);
    /// WinUI `ControlFillColorDisabled`. Same, disabled.
    control_fill_color_disabled: hex(0xF9F9F9, 0.302), hex(0xFFFFFF, 0.043);
    /// WinUI `ControlFillColorInputActive`. Text box with focus, rename box.
    control_fill_color_input_active: hex(0xFFFFFF, 1.0), hex(0x1E1E1E, 0.702);
    /// WinUI `ControlStrongFillColorDefault`. Scroll bar thumb.
    control_strong_fill_color_default: hex(0x000000, 0.447), hex(0xFFFFFF, 0.545);
    /// WinUI `ControlStrongFillColorDisabled`. Scroll bar thumb, disabled.
    control_strong_fill_color_disabled: hex(0x000000, 0.3176), hex(0xFFFFFF, 0.247);
    /// WinUI `ControlSolidFillColorDefault`. Drag image backplate, toggle knob backplate.
    control_solid_fill_color_default: hex(0xFFFFFF, 1.0), hex(0x454545, 1.0);
    /// WinUI `ControlAltFillColorSecondary`. Check box and toggle, off.
    control_alt_fill_color_secondary: hex(0x000000, 0.024), hex(0x000000, 0.098);
    /// WinUI `ControlAltFillColorTertiary`. Check box and toggle, off, hover.
    control_alt_fill_color_tertiary: hex(0x000000, 0.059), hex(0xFFFFFF, 0.043);
    /// WinUI `ControlAltFillColorQuarternary`. Usage meter and progress track.
    control_alt_fill_color_quarternary: hex(0x000000, 0.094), hex(0xFFFFFF, 0.071);
    /// WinUI `SubtleFillColorTransparent`. Toolbar button, list row, nav row at rest.
    subtle_fill_color_transparent: hex(0xFFFFFF, 0.0), hex(0xFFFFFF, 0.0);
    /// WinUI `SubtleFillColorSecondary`. Same, hover; nav row selected.
    subtle_fill_color_secondary: hex(0x000000, 0.035), hex(0xFFFFFF, 0.059);
    /// WinUI `SubtleFillColorTertiary`. Same, pressed.
    subtle_fill_color_tertiary: hex(0x000000, 0.024), hex(0xFFFFFF, 0.039);
    /// WinUI `AccentFillColorDisabled`. Accent button, disabled.
    accent_fill_color_disabled: hex(0x000000, 0.216), hex(0xFFFFFF, 0.157);

    // Stroke
    /// WinUI `ControlStrokeColorDefault`. 1 px control border.
    control_stroke_color_default: hex(0x000000, 0.059), hex(0xFFFFFF, 0.071);
    /// WinUI `ControlStrokeColorSecondary`. Bottom edge of the control border.
    control_stroke_color_secondary: hex(0x000000, 0.161), hex(0xFFFFFF, 0.094);
    /// WinUI `ControlStrokeColorOnAccentDefault`. Accent button border.
    control_stroke_color_on_accent_default: hex(0xFFFFFF, 0.078), hex(0xFFFFFF, 0.078);
    /// WinUI `ControlStrokeColorOnAccentSecondary`. Bottom edge of the accent button border.
    control_stroke_color_on_accent_secondary: hex(0x000000, 0.4), hex(0x000000, 0.137);
    /// WinUI `ControlStrongStrokeColorDefault`. Text box bottom edge, check box and toggle border.
    control_strong_stroke_color_default: hex(0x000000, 0.447), hex(0xFFFFFF, 0.545);
    /// WinUI `ControlStrongStrokeColorDisabled`. Same, disabled.
    control_strong_stroke_color_disabled: hex(0x000000, 0.216), hex(0xFFFFFF, 0.157);
    /// WinUI `CardStrokeColorDefault`. Edge of the content layer, settings group border.
    card_stroke_color_default: hex(0x000000, 0.059), hex(0x000000, 0.098);
    /// WinUI `SurfaceStrokeColorDefault`. Window and dialog outline.
    surface_stroke_color_default: hex(0x757575, 0.4), hex(0x757575, 0.4);
    /// WinUI `SurfaceStrokeColorFlyout`. Menu, flyout and tooltip outline.
    surface_stroke_color_flyout: hex(0x000000, 0.059), hex(0x000000, 0.2);
    /// WinUI `DividerStrokeColorDefault`. All hairline dividers.
    divider_stroke_color_default: hex(0x000000, 0.059), hex(0xFFFFFF, 0.082);
    /// WinUI `FocusStrokeColorOuter`. Focus ring, outer.
    focus_stroke_color_outer: hex(0x000000, 0.894), hex(0xFFFFFF, 1.0);
    /// WinUI `FocusStrokeColorInner`. Focus ring, inner.
    focus_stroke_color_inner: hex(0xFFFFFF, 0.702), hex(0x000000, 0.702);

    // Layers and backgrounds
    /// WinUI `SolidBackgroundFillColorBaseAlt`. Backdrop when Mica Alt is unavailable.
    solid_background_fill_color_base_alt: hex(0xDADADA, 1.0), hex(0x0A0A0A, 1.0);
    /// WinUI `SolidBackgroundFillColorBase`. Backdrop when Mica is unavailable; dialog button row.
    solid_background_fill_color_base: hex(0xF3F3F3, 1.0), hex(0x202020, 1.0);
    /// WinUI `SolidBackgroundFillColorTertiary`. Dragged tab.
    solid_background_fill_color_tertiary: hex(0xF9F9F9, 1.0), hex(0x282828, 1.0);
    /// WinUI `SolidBackgroundFillColorQuarternary`. Opaque menu, dialog and Quick Look surface.
    solid_background_fill_color_quarternary: hex(0xFFFFFF, 1.0), hex(0x2C2C2C, 1.0);
    /// WinUI `LayerOnMicaBaseAltFillColorDefault`. On the backdrop: selected tab and navigation row. Nothing else lets
    /// the wallpaper through.
    layer_on_mica_base_alt_fill_color_default: hex(0xFFFFFF, 0.702), hex(0x3A3A3A, 0.451);
    /// WinUI `LayerOnMicaBaseAltFillColorSecondary`. Unselected tab, hover.
    layer_on_mica_base_alt_fill_color_secondary: hex(0x000000, 0.039), hex(0xFFFFFF, 0.059);
    /// WinUI `LayerFillColorDefault`. A lighter area inside a surface: Storage's panel, the terminal's empty space.
    layer_fill_color_default: hex(0xFFFFFF, 0.502), hex(0x3A3A3A, 0.298);
    /// WinUI `LayerFillColorAlt`. Dialog content area.
    layer_fill_color_alt: hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 0.051);
    /// WinUI `CardBackgroundFillColorDefault`. Settings group.
    card_background_fill_color_default: hex(0xFFFFFF, 0.702), hex(0xFFFFFF, 0.051);
    /// WinUI `CardBackgroundFillColorSecondary`. Settings group row, hover.
    card_background_fill_color_secondary: hex(0xF6F6F6, 0.502), hex(0xFFFFFF, 0.031);
    /// WinUI `SmokeFillColorDefault`. Behind modal dialogs only.
    smoke_fill_color_default: hex(0x000000, 0.302), hex(0x000000, 0.302);

    // Status
    /// WinUI `SystemFillColorSuccess`. Finished.
    system_fill_color_success: hex(0x0F7B0F, 1.0), hex(0x6CCB5F, 1.0);
    /// WinUI `SystemFillColorCaution`. Warning icon.
    system_fill_color_caution: hex(0x9D5D00, 1.0), hex(0xFCE100, 1.0);
    /// WinUI `SystemFillColorCritical`. Error icon, nearly full drive meter.
    system_fill_color_critical: hex(0xC42B1C, 1.0), hex(0xFF99A4, 1.0);
    /// WinUI `SystemFillColorNeutral`. Neutral badge.
    system_fill_color_neutral: hex(0x000000, 0.447), hex(0xFFFFFF, 0.545);
    /// WinUI `SystemFillColorSuccessBackground`. Success info bar.
    system_fill_color_success_background: hex(0xDFF6DD, 1.0), hex(0x393D1B, 1.0);
    /// WinUI `SystemFillColorCautionBackground`. Warning info bar.
    system_fill_color_caution_background: hex(0xFFF4CE, 1.0), hex(0x433519, 1.0);
    /// WinUI `SystemFillColorCriticalBackground`. Error info bar.
    system_fill_color_critical_background: hex(0xFDE7E9, 1.0), hex(0x442726, 1.0);

    // Bex
    /// Command bar, navigation pane, status bar. Opaque, so that the wallpaper cannot tint it.
    surface_chrome: hex(0xF3F3F3, 1.0), hex(0x202020, 1.0);
    /// What the window is about: file list, preview pane, every tab's own view. One step lighter than the chrome
    /// in both themes, whatever the wallpaper is and whether the window is active or not.
    surface_content: hex(0xF9F9F9, 1.0), hex(0x282828, 1.0);
    /// Close button, hover. Its glyph turns white.
    bex_caption_close_fill: hex(0xC42B1C, 1.0), hex(0xC42B1C, 1.0);
    /// Selected row, focus is elsewhere or the window is inactive.
    bex_selection_fill_inactive: hex(0x000000, 0.07), hex(0xFFFFFF, 0.09);
    /// Characters matched by search and type-ahead.
    bex_find_match_fill: hex(0xFFC800, 0.42), hex(0xFFC800, 0.3);

    // File categories, Storage tab only
    /// Files of this category.
    bex_category_documents: hex(0x34559C, 1.0), hex(0x4F74C1, 1.0);
    /// Text on the category colour of the same name.
    bex_category_documents_ink: hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 1.0);
    /// Files of this category.
    bex_category_pictures: hex(0x007F68, 1.0), hex(0x319C84, 1.0);
    /// Text on the category colour of the same name.
    bex_category_pictures_ink: hex(0xFFFFFF, 1.0), hex(0x1A1A1A, 1.0);
    /// Files of this category.
    bex_category_media: hex(0xD78EDD, 1.0), hex(0xDD8BE4, 1.0);
    /// Text on the category colour of the same name.
    bex_category_media_ink: hex(0x1A1A1A, 1.0), hex(0x1A1A1A, 1.0);
    /// Files of this category.
    bex_category_archives: hex(0xA37C0E, 1.0), hex(0xC39300, 1.0);
    /// Text on the category colour of the same name.
    bex_category_archives_ink: hex(0x1A1A1A, 1.0), hex(0x1A1A1A, 1.0);
    /// Files of this category.
    bex_category_apps: hex(0x903A1D, 1.0), hex(0xC3522C, 1.0);
    /// Text on the category colour of the same name.
    bex_category_apps_ink: hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 1.0);
    /// Files of this category.
    bex_category_code: hex(0x79B976, 1.0), hex(0x71CA6D, 1.0);
    /// Text on the category colour of the same name.
    bex_category_code_ink: hex(0x1A1A1A, 1.0), hex(0x1A1A1A, 1.0);
    /// Files of this category.
    bex_category_other: hex(0x8F8F8F, 1.0), hex(0x6E6E6E, 1.0);
    /// Text on the category colour of the same name.
    bex_category_other_ink: hex(0x1A1A1A, 1.0), hex(0xFFFFFF, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_surfaces_are_neutral_greys() {
        // The mockups were drawn over a blue stand-in for Mica. Windows 11's own surfaces are grey.
        let colors = Colors::new(ThemeMode::Dark, &AccentRamp::default());
        for surface in [
            colors.solid_background_fill_color_base_alt,
            colors.solid_background_fill_color_base,
            colors.solid_background_fill_color_tertiary,
            colors.solid_background_fill_color_quarternary,
            colors.layer_on_mica_base_alt_fill_color_default,
            colors.layer_fill_color_default,
            colors.surface_chrome,
            colors.surface_content,
        ] {
            assert_eq!(surface.s, 0.0, "{surface:?} has a hue");
        }
    }

    #[test]
    fn content_is_lighter_than_the_chrome_around_it() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let colors = Colors::new(mode, &AccentRamp::default());
            assert!(colors.surface_content.l > colors.surface_chrome.l);
            // Opaque: a translucent surface takes its hue from the wallpaper and its order from the focus.
            assert_eq!(colors.surface_content.a, 1.0);
            assert_eq!(colors.surface_chrome.a, 1.0);
        }
    }

    #[test]
    fn accent_colors_follow_the_ramp() {
        let ramp = AccentRamp::from_rgb(0x111111, 0x222222, 0x333333, 0x444444, 0x555555);
        let light = Colors::new(ThemeMode::Light, &ramp);
        let dark = Colors::new(ThemeMode::Dark, &ramp);
        assert_eq!(light.accent_fill_color_default, ramp.dark_1);
        assert_eq!(light.accent_text_fill_color_primary, ramp.dark_2);
        assert_eq!(dark.accent_fill_color_default, ramp.light_2);
        assert_eq!(dark.accent_text_fill_color_primary, ramp.light_3);
        assert_eq!(dark.bex_selection_fill, ramp.light_2.opacity(0.16));
    }
}
