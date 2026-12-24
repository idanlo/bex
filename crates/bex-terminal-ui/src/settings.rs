//! What a person can choose about terminals.

use gpui::{App, Global, Pixels, px};

/// The terminal's part of Settings. `bex-app` fills it from the saved settings; every open terminal follows it.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalSettings {
    /// The id of the shell for new terminals, such as `pwsh` or `wsl:Ubuntu`. `None`, or one that is gone: the best one
    /// that is installed.
    pub shell: Option<String>,
    /// Text size, before the text size of Windows is applied.
    pub text_size: Pixels,
    /// Ask before pasting several lines.
    pub confirm_paste_lines: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: None,
            text_size: bex_ui::TERMINAL.size,
            confirm_paste_lines: true,
        }
    }
}

impl Global for TerminalSettings {}

/// Outside of these, nothing can be read or nothing fits.
const TEXT_SIZES: std::ops::RangeInclusive<Pixels> = px(8.)..=px(36.);

impl TerminalSettings {
    /// The settings now.
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Changes them, for every terminal.
    ///
    /// Terminals change them too: "Don't ask again" switches [`Self::confirm_paste_lines`] off. To save that, observe
    /// the global with `cx.observe_global::<TerminalSettings>`.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let mut settings = Self::get(cx).clone();
        change(&mut settings);
        settings.text_size = settings
            .text_size
            .clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end());
        if settings != *Self::get(cx) {
            cx.set_global(settings);
        }
    }
}
