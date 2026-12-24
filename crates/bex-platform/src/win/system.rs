//! The look of Windows (windows-shell.md, section 13).

use std::time::Duration;

use bex_core::error::Result;
use windows::{
    UI::ViewManagement::{UIColorType, UISettings},
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::ERROR_SUCCESS,
        Graphics::{Dwm::DwmIsCompositionEnabled, Gdi::*},
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
            SystemInformation::OSVERSIONINFOEXW,
            SystemServices::VER_NT_WORKSTATION,
            Threading::GetCurrentProcessId,
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                GetCaretBlinkTime, GetSystemMetrics, SM_REMOTESESSION, SPI_GETHIGHCONTRAST,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
            },
        },
    },
    core::w,
};

use super::events::{self, Topic};
use crate::{
    Accent, BackdropFacts, Changed, ContrastColors, Look, Registration, Rgb, System,
    fallback::GenericSystem,
};

/// The person's settings.
pub struct WindowsSystem;

impl System for WindowsSystem {
    fn double_click_time(&self) -> Duration {
        // SAFETY: only returns a number.
        let time = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
        Duration::from_millis(time.into())
    }

    fn look(&self) -> Look {
        let look = settings().unwrap_or_else(|e| {
            log::warn!("can't read the look of Windows: {e}");
            Look {
                // Nobody knows, and solid is never wrong.
                transparency: false,
                ..GenericSystem.look()
            }
        });
        let contrast = contrast();
        let facts = facts(look.transparency, contrast.is_some());
        Look {
            contrast,
            no_mica: facts.no_mica(),
            ..look
        }
    }

    fn no_mica(&self) -> Option<&'static str> {
        backdrop_facts().no_mica()
    }

    fn battery_saver(&self) -> bool {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: fills a structure of ours.
        unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1
    }

    fn on_change(&self, changed: Changed) -> Result<Registration> {
        events::subscribe(Topic::Look, changed)
    }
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
        no_mica: None,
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

/// What can be said about the backdrop without COM.
pub fn backdrop_facts() -> BackdropFacts {
    facts(transparency_effects(), contrast().is_some())
}

fn facts(transparency: bool, contrast: bool) -> BackdropFacts {
    let (build, server) = version();
    // SAFETY: only returns a truth value, or an error, which counts as no.
    let composed = unsafe { DwmIsCompositionEnabled() }.is_ok_and(|on| on.as_bool());
    let facts = BackdropFacts {
        build,
        server,
        remote: remote(),
        composed,
        transparency,
        contrast,
        energy_saver: WindowsSystem.battery_saver(),
    };
    match std::env::var("BEX_PRETEND") {
        Ok(words) => facts.pretend(&words),
        Err(_) => facts,
    }
}

/// The build number, and whether this is a server. The usual question gives an old number to programs that don't name
/// Windows 10 in their manifest, so this asks as GPUI does, whose answer decides whether it asks for Mica.
fn version() -> (u32, bool) {
    let mut version = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours. Its first field says that it is the longer one of the two that are allowed.
    let asked = unsafe { RtlGetVersion((&raw mut version).cast()) };
    if asked.is_err() {
        return (0, false);
    }
    let server = u32::from(version.wProductType) != VER_NT_WORKSTATION;
    (version.dwBuildNumber, server)
}

/// The person sees this session on another computer.
fn remote() -> bool {
    let mut session = 0;
    // SAFETY: these only return numbers, or write one of ours.
    unsafe {
        // Some remote sessions with a graphics card of their own answer no here. They are not the one at the console
        // either.
        GetSystemMetrics(SM_REMOTESESSION) != 0
            || ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_err()
            || session != WTSGetActiveConsoleSessionId()
    }
}

/// The switch in Settings, Personalization, Colors, as it is saved. On when nobody has touched it.
fn transparency_effects() -> bool {
    let (mut on, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: both names end with a zero, and Windows writes at most `size` bytes.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut on).cast()),
            Some(&mut size),
        )
    };
    read != ERROR_SUCCESS || on != 0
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
