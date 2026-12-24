//! The colours of text that is not prose. They are the ones Visual Studio uses in its light and dark themes, checked
//! against the pane's background for a contrast of 4.5 to 1.

use bex_preview::model::Tone;
use bex_ui::{Colors, ThemeMode};
use gpui::{Hsla, rgb};

pub(crate) fn color(tone: Tone, mode: ThemeMode, colors: &Colors) -> Hsla {
    let pick = |light: u32, dark: u32| -> Hsla {
        match mode {
            ThemeMode::Light => rgb(light).into(),
            ThemeMode::Dark => rgb(dark).into(),
        }
    };
    match tone {
        Tone::Comment => pick(0x3B7A2A, 0x7FB26E),
        Tone::Keyword => pick(0x0B4FBF, 0x6CB2F0),
        Tone::String => pick(0xA31515, 0xDCA088),
        Tone::Number => pick(0x0B6E4F, 0xB5CEA8),
        Tone::Type => pick(0x1F6F86, 0x5CC9B4),
        Tone::Function => pick(0x7A5A17, 0xDCDCAA),
        Tone::Constant => pick(0x7A2EA8, 0xC9A0E8),
        Tone::Tag => pick(0x800000, 0x6CB2F0),
        Tone::Attribute => pick(0xB0380A, 0x9CDCFE),
        Tone::Added => colors.system_fill_color_success,
        Tone::Removed => colors.system_fill_color_critical,
        Tone::Offset => colors.text_fill_color_tertiary,
        Tone::Punctuation => colors.text_fill_color_secondary,
        _ => colors.text_fill_color_primary,
    }
}
