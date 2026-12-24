//! Shadows. Only things that float above the window have one.

use gpui::{BoxShadow, Styled, black, px};

use crate::{Theme, ThemeMode};

/// How far something floats above the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// Tooltips.
    Tooltip,
    /// Menus, flyouts, a dragged tab.
    Flyout,
    /// Dialogs and Quick Look.
    Dialog,
}

impl Elevation {
    /// The shadows of this height in `mode`.
    ///
    /// GPUI hands `blur_radius` to the shader as the Gaussian's sigma, and CSS blur is twice sigma: the values
    /// here are half of those in `tokens.css`.
    pub fn shadows(self, mode: ThemeMode) -> Vec<BoxShadow> {
        let alpha = |light: f32, dark: f32| match mode {
            ThemeMode::Light => light,
            ThemeMode::Dark => dark,
        };
        let shadow = |y: f32, blur: f32, alpha: f32| {
            BoxShadow::new(px(0.), px(y), black().opacity(alpha)).blur_radius(px(blur))
        };
        match self {
            Self::Tooltip => vec![shadow(4., 4., alpha(0.14, 0.26))],
            Self::Flyout => vec![shadow(8., 8., alpha(0.14, 0.26))],
            Self::Dialog => vec![
                shadow(32., 32., alpha(0.19, 0.37)),
                shadow(2., 10.5, alpha(0.15, 0.37)),
            ],
        }
    }
}

/// Adds [`Elevation`] to every element.
pub trait ElevationExt: Styled + Sized {
    /// Floats this element at `elevation`.
    fn elevation(self, elevation: Elevation, theme: &Theme) -> Self {
        self.shadow(elevation.shadows(theme.mode))
    }
}

impl<E: Styled> ElevationExt for E {}
