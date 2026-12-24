//! The look of Windows (windows-shell.md, section 13).

use std::time::Duration;

use bex_core::error::Result;
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::{
        Graphics::Gdi::*,
        System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                GetCaretBlinkTime, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SystemParametersInfoW,
            },
        },
    },
};

use crate::{
    Accent, Changed, ContrastColors, Look, Registration, Rgb, System, fallback::GenericSystem,
};

/// The person's settings.
pub struct WindowsSystem;

impl System for WindowsSystem {
    fn look(&self) -> Look {
        let look = settings().unwrap_or_else(|e| {
            log::warn!("can't read the look of Windows: {e}");
            GenericSystem.look()
        });
        Look {
            contrast: contrast(),
            ..look
        }
    }

    fn battery_saver(&self) -> bool {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: fills a structure of ours.
        unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1
    }

    fn on_change(&self, changed: Changed) -> Result<Registration> {
        watch(changed).map_err(super::error)
    }
}

/// `UISettings` calls back on threads of Windows, one call for each part of a change, for as long as it lives.
fn watch(changed: Changed) -> windows::core::Result<Registration> {
    let settings = UISettings::new()?;
    let handler = || {
        let changed = changed.clone();
        TypedEventHandler::new(move |_, _| {
            changed();
            Ok(())
        })
    };
    let colors = settings.ColorValuesChanged(&handler())?;
    let effects = settings.AdvancedEffectsEnabledChanged(&handler())?;
    let text = settings.TextScaleFactorChanged(&handler())?;
    let animations = settings.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
        changed();
        Ok(())
    }))?;
    Ok(Registration::new(move || {
        let _ = settings.RemoveColorValuesChanged(colors);
        let _ = settings.RemoveAdvancedEffectsEnabledChanged(effects);
        let _ = settings.RemoveTextScaleFactorChanged(text);
        let _ = settings.RemoveAnimationsEnabledChanged(animations);
    }))
}

fn settings() -> windows::core::Result<Look> {
    let settings = UISettings::new()?;
    let color = |which| settings.GetColorValue(which).map(|c| Rgb(c.R, c.G, c.B));
    let Rgb(red, green, blue) = color(UIColorType::Foreground)?;
    Ok(Look {
        // Microsoft's own formula for "is this colour light". Light text means a dark theme.
        dark: 5 * green as u32 + 2 * red as u32 + blue as u32 > 8 * 128,
        accent: Accent {
            dark3: color(UIColorType::AccentDark3)?,
            dark2: color(UIColorType::AccentDark2)?,
            dark1: color(UIColorType::AccentDark1)?,
            base: color(UIColorType::Accent)?,
            light1: color(UIColorType::AccentLight1)?,
            light2: color(UIColorType::AccentLight2)?,
            light3: color(UIColorType::AccentLight3)?,
        },
        contrast: None,
        animations: settings.AnimationsEnabled()?,
        transparency: settings.AdvancedEffectsEnabled()?,
        text_scale: settings.TextScaleFactor()? as f32,
        caret_blink: caret_blink(),
    })
}

fn caret_blink() -> Option<Duration> {
    // SAFETY: takes nothing and only reads a setting of the session.
    match unsafe { GetCaretBlinkTime() } {
        0 | u32::MAX => None,
        milliseconds => Some(Duration::from_millis(milliseconds.into())),
    }
}

fn contrast() -> Option<ContrastColors> {
    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure belongs to this question and knows its size. The name in it, which Windows sets, is not
    // read.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            Some((&raw mut state).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if asked.is_err() || !state.dwFlags.contains(HCF_HIGHCONTRASTON) {
        return None;
    }
    let color = |which| {
        // SAFETY: only returns a number, `0x00BBGGRR`.
        let [red, green, blue, _] = unsafe { GetSysColor(which) }.to_le_bytes();
        Rgb(red, green, blue)
    };
    Some(ContrastColors {
        window: color(COLOR_WINDOW),
        text: color(COLOR_WINDOWTEXT),
        link: color(COLOR_HOTLIGHT),
        disabled: color(COLOR_GRAYTEXT),
        selection: color(COLOR_HIGHLIGHT),
        selection_text: color(COLOR_HIGHLIGHTTEXT),
        button: color(COLOR_BTNFACE),
        button_text: color(COLOR_BTNTEXT),
    })
}
