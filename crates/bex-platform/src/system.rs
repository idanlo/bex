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
    /// "Transparency effects" is on.
    pub transparency: bool,
    /// Why Windows draws no Mica behind windows right now, in a few words for the log: see [`BackdropFacts`]. `None`: it
    /// does. With a reason, a window has to paint its whole background, or the person sees through it.
    pub no_mica: Option<&'static str>,
    /// "Text size", from 1.0 to 2.25.
    pub text_scale: f32,
    /// How long the text caret shows and then hides. `None`: it doesn't blink. Windows has no event for this one, so it
    /// is right again after another change or the next start.
    pub caret_blink: Option<Duration>,
}

/// What decides whether Windows draws Mica behind a window that asks for it.
///
/// Nothing says so directly: asking for Mica succeeds where it is never drawn, and the window is then see-through. So Mica
/// counts as drawn only where every one of these is right, and what could not be found out counts as wrong. A grey bar is a
/// detail; a see-through one looks broken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackdropFacts {
    /// The build number of Windows. 0 when it isn't known.
    pub build: u32,
    /// Windows Server, and the Windows 11 that several people use at once through Remote Desktop.
    pub server: bool,
    /// The person sits at another computer: Remote Desktop.
    pub remote: bool,
    /// The Desktop Window Manager puts the windows together.
    pub composed: bool,
    /// "Transparency effects" is on.
    pub transparency: bool,
    /// A contrast theme is on.
    pub contrast: bool,
    /// Energy saver is on.
    pub energy_saver: bool,
}

impl BackdropFacts {
    /// Windows 11 22H2, the first with `DWMWA_SYSTEMBACKDROP_TYPE`. Earlier ones know nothing of it, and GPUI doesn't
    /// even ask them. The first Windows 11 has Mica in another way, which isn't documented.
    const FIRST_BUILD: u32 = 22621;

    /// Why no Mica is drawn. `None`: it is.
    pub fn no_mica(&self) -> Option<&'static str> {
        let reasons = [
            (
                self.build < Self::FIRST_BUILD,
                "Windows is older than Windows 11 22H2",
            ),
            (self.server, "this is a Windows Server"),
            (self.remote, "this is a remote session"),
            (!self.composed, "the desktop is not composed"),
            (self.contrast, "a contrast theme is on"),
            (!self.transparency, "Transparency effects are off"),
            (self.energy_saver, "energy saver is on"),
        ];
        let reason = reasons.into_iter().find(|(applies, _)| *applies);
        reason.map(|(_, words)| words)
    }

    /// Which Windows this is, in words.
    fn windows(&self) -> String {
        let kind = if self.server { ", Server" } else { "" };
        let place = if self.remote { ", remote session" } else { "" };
        format!("Windows build {}{kind}{place}", self.build)
    }

    /// The same facts on another Windows, to see on a test PC what Bex does there: what `BEX_PRETEND` holds, such as
    /// `19045`, `server` or `remote`. It can only take Mica away, never promise it where there is none.
    pub fn pretend(mut self, words: &str) -> Self {
        for word in words.split(|c: char| !c.is_ascii_alphanumeric()) {
            match word {
                "server" => self.server = true,
                "remote" => self.remote = true,
                _ => {
                    if let Ok(build) = word.parse::<u32>() {
                        self.build = self.build.min(build);
                    }
                }
            }
        }
        self
    }
}

/// Which Windows this is, for the log and for "Copy diagnostic info": what goes wrong on one PC and not on another often
/// depends on it. Quick.
pub fn which_windows() -> String {
    #[cfg(windows)]
    return crate::win::system::backdrop_facts().windows();
    #[cfg(not(windows))]
    BackdropFacts::default().windows()
}

/// Settings of Windows (windows-shell.md, section 13).
pub trait System: Send + Sync {
    /// The current look. Quick, except that the first call takes some milliseconds: make it on a worker at startup.
    fn look(&self) -> Look;

    /// [`Look::no_mica`], as far as it can be said without COM: for the first window, which opens before the look is known.
    /// Quick.
    fn no_mica(&self) -> Option<&'static str>;

    /// Energy saver is on: stop optional work such as thumbnails and indexing. Quick.
    fn battery_saver(&self) -> bool;

    /// How far apart two clicks may be to make a double click: what the person has set for the mouse. Quick.
    fn double_click_time(&self) -> Duration {
        Duration::from_millis(500) // Windows' own, unless somebody changed it
    }

    /// Calls back when anything in [`Look`] or [`battery_saver`](Self::battery_saver) changes. Returns at once.
    fn on_change(&self, changed: Changed) -> Result<Registration>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Windows 11 24H2 at the desk, as it comes.
    const NEW: BackdropFacts = BackdropFacts {
        build: 26100,
        server: false,
        remote: false,
        composed: true,
        transparency: true,
        contrast: false,
        energy_saver: false,
    };

    #[test]
    fn mica_only_where_windows_draws_it() {
        let on = |build| BackdropFacts { build, ..NEW }.no_mica().is_none();
        assert!(on(26100) && on(22631) && on(22621));
        // The first Windows 11, Windows 10 22H2 and 1809, Server 2022, and one that didn't say.
        for build in [22000, 19045, 17763, 20348, 0] {
            assert!(!on(build), "{build}");
        }
        let server = BackdropFacts {
            server: true,
            ..NEW
        };
        let remote = BackdropFacts {
            remote: true,
            ..NEW
        };
        let loose = BackdropFacts {
            composed: false,
            ..NEW
        };
        let contrast = BackdropFacts {
            contrast: true,
            ..NEW
        };
        let plain = BackdropFacts {
            transparency: false,
            ..NEW
        };
        let saving = BackdropFacts {
            energy_saver: true,
            ..NEW
        };
        for facts in [server, remote, loose, contrast, plain, saving] {
            assert!(facts.no_mica().is_some(), "{facts:?}");
        }
    }

    #[test]
    fn says_which_windows() {
        assert_eq!(NEW.windows(), "Windows build 26100");
        let there = NEW.pretend("17763, server, remote");
        assert_eq!(
            there.windows(),
            "Windows build 17763, Server, remote session"
        );
    }

    #[test]
    fn pretending_only_takes_mica_away() {
        let same = NEW.pretend("");
        assert_eq!(same, NEW);
        assert_eq!(NEW.pretend("19045").build, 19045);
        assert!(NEW.pretend("remote").remote && NEW.pretend("22631+server").server);
        let old = BackdropFacts {
            build: 19045,
            ..NEW
        };
        assert_eq!(old.pretend("26100"), old);
        assert_eq!(old.pretend("nonsense, 99999999999"), old);
    }
}
