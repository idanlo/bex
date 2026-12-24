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

/// Below this, text is hard to make out, and [`readable`] changes it.
const TOO_CLOSE: f32 = 3.;
/// What it changes it to: the contrast that text needs.
const ENOUGH: f32 = 4.5;

/// A colour for text on this background that can be read.
///
/// A program picks colours for a background that it does not know: dark blue on what it thinks is grey, black on a
/// "white" that a light theme has as a dark grey. Such text keeps its hue and gets lighter or darker. Text in exactly
/// the colour behind it stays as it is: the program hides it.
pub fn readable(text: Rgb, background: Rgb) -> Rgb {
    let paper = luminance(background);
    if text == background || contrast(luminance(text), paper) >= TOO_CLOSE {
        return text;
    }
    // Towards the side it is on already, as long as there is room for it there. White on green or red reads better than
    // the numbers say, so light text stays light a little longer.
    let (black, white) = (contrast(0., paper), contrast(1., paper));
    let lighter = if luminance(text) >= paper {
        white >= TOO_CLOSE || white > black
    } else {
        black < ENOUGH && white > black
    };
    let end = if lighter { 255. } else { 0. };
    let blend = |part: u8, step: u8| {
        let part = f32::from(part);
        (part + (end - part) * f32::from(step) / 16.).round() as u8
    };
    (1..=16)
        .map(|step| {
            Rgb(
                blend(text.0, step),
                blend(text.1, step),
                blend(text.2, step),
            )
        })
        .find(|color| contrast(luminance(*color), paper) >= ENOUGH)
        .unwrap_or(if lighter {
            Rgb(255, 255, 255)
        } else {
            Rgb(0, 0, 0)
        })
}

fn contrast(one: f32, other: f32) -> f32 {
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_can_be_read_on_every_background() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let palette = palette(mode);
            for back in palette.basic.into_iter().chain([palette.background]) {
                for text in palette.basic.into_iter().chain([palette.foreground]) {
                    let shown = readable(text, back);
                    if text == back {
                        assert_eq!(shown, text, "hidden text stays hidden");
                        continue;
                    }
                    let contrast = contrast(luminance(shown), luminance(back));
                    assert!(contrast >= TOO_CLOSE, "{text:?} on {back:?}: {contrast:.2}");
                }
            }
        }
        // What can be read is not touched.
        let plain = Palette::DARK;
        assert_eq!(
            readable(plain.foreground, plain.background),
            plain.foreground
        );
        // Light letters on green stay light. On yellow they cannot.
        let [green, yellow, white] = [2, 3, 7].map(|index| plain.basic[index]);
        assert!(luminance(readable(white, green)) > luminance(white));
        assert!(luminance(readable(white, yellow)) < luminance(yellow));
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
