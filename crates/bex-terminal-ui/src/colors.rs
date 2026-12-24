//! The terminal's colours in both themes.

use bex_term::{Palette, Rgb};
use bex_ui::ThemeMode;

/// The colours for a theme.
pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette::DARK,
        ThemeMode::Light => LIGHT,
    }
}

/// "One Half Light" with colours that can be read.
///
/// In the original the bright yellow that PowerShell gives to commands, and white, all but disappear on white. Here all
/// sixteen have the contrast that text needs. That makes "white" a grey, as other terminals with a light theme do.
const LIGHT: Palette = Palette {
    basic: [
        Rgb::hex(0x383A42),
        Rgb::hex(0xC73A2D),
        Rgb::hex(0x357A33),
        Rgb::hex(0x8F6100),
        Rgb::hex(0x0170A0),
        Rgb::hex(0xA626A4),
        Rgb::hex(0x07768C),
        Rgb::hex(0x5A5D67),
        Rgb::hex(0x4F525D),
        Rgb::hex(0xC4314B),
        Rgb::hex(0x2F7D32),
        Rgb::hex(0x9E5C00),
        Rgb::hex(0x0B63C4),
        Rgb::hex(0x9A2FAE),
        Rgb::hex(0x0B7381),
        Rgb::hex(0x686B75),
    ],
    ..Palette::LIGHT
};

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Rgb) -> f32 {
        let part = |value: u8| {
            let value = f32::from(value) / 255.;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(color.0) + 0.7152 * part(color.1) + 0.0722 * part(color.2)
    }

    #[test]
    fn every_colour_can_be_read_on_the_light_background() {
        let palette = palette(ThemeMode::Light);
        let paper = luminance(palette.background);
        for (index, color) in palette.basic.into_iter().enumerate() {
            let contrast = (paper + 0.05) / (luminance(color) + 0.05);
            assert!(contrast >= 4.5, "colour {index}: {contrast:.2}");
        }
    }
}
