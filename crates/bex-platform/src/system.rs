//! How Windows is set to look and behave.

use std::time::Duration;

use bex_core::error::Result;

use crate::{Changed, Registration};

/// A colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// The accent colour and Windows' own lighter and darker shades of it.
///
/// Windows uses `dark1` for filled buttons in the light theme and `light2` in the dark one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // named as in `UIColorType`
pub struct Accent {
    pub dark3: Rgb,
    pub dark2: Rgb,
    pub dark1: Rgb,
    pub base: Rgb,
    pub light1: Rgb,
    pub light2: Rgb,
    pub light3: Rgb,
}

/// The colours of a contrast theme. Use only these while one is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContrastColors {
    /// Background of everything.
    pub window: Rgb,
    /// Text on it.
    pub text: Rgb,
    /// Links.
    pub link: Rgb,
    /// Text of what can't be used.
    pub disabled: Rgb,
    /// Background of what is selected.
    pub selection: Rgb,
    /// Text on that.
    pub selection_text: Rgb,
    /// Background of buttons.
    pub button: Rgb,
    /// Text on buttons.
    pub button_text: Rgb,
}

/// Everything about the look of Windows that Bex follows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Apps are dark.
    pub dark: bool,
    /// The accent colour.
    pub accent: Accent,
    /// Set while a contrast theme is on.
    pub contrast: Option<ContrastColors>,
    /// "Animation effects" is on. Without it nothing in Bex may move.
    pub animations: bool,
    /// "Transparency effects" is on. Without it use an opaque background instead of Mica.
    pub transparency: bool,
    /// "Text size", from 1.0 to 2.25.
    pub text_scale: f32,
    /// How long the text caret shows and then hides. `None`: it doesn't blink. Windows has no event for this one, so it
    /// is right again after another change or the next start.
    pub caret_blink: Option<Duration>,
}

/// Settings of Windows (windows-shell.md, section 13).
pub trait System: Send + Sync {
    /// The current look. Quick, except that the first call takes some milliseconds: make it on a worker at startup.
    fn look(&self) -> Look;

    /// Energy saver is on: stop optional work such as thumbnails and indexing. Quick.
    fn battery_saver(&self) -> bool;

    /// How far apart two clicks may be to make a double click: what the person has set for the mouse. Quick.
    fn double_click_time(&self) -> Duration {
        Duration::from_millis(500) // Windows' own, unless somebody changed it
    }

    /// Calls back when anything in [`Look`] or [`battery_saver`](Self::battery_saver) changes. Blocks: the first call
    /// loads a part of Windows. Today the energy saver and contrast themes are not noticed on their own.
    fn on_change(&self, changed: Changed) -> Result<Registration>;
}
