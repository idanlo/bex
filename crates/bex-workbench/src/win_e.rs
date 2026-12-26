//! "Open Bex with Win+E" and "Open folders from other apps in Bex": the rows in Settings, and what the first shares with the
//! card of the first start ([`crate::offer`]).
//!
//! Windows keeps these settings, not Bex, so it is asked whenever the page comes to the front. Whoever changes one, the
//! answer lands here, so that the row and the card never say two different things.

use std::path::PathBuf;

use bex_core::error::{Error, ErrorKind, Result};
use bex_platform::win_e::{self, Dead, ExePlace, Opens, Switch};
use gpui::{App, AppContext as _, Global, SharedString, Task};

use crate::{SettingRow, offer, settings_rows_changed};

/// What Windows answered last about each [`Switch`].
#[derive(Default)]
struct Switches([Known; 2]);

impl Global for Switches {}

impl Switches {
    fn of(switch: Switch, cx: &mut App) -> &mut Known {
        &mut cx.default_global::<Self>().0[switch as usize]
    }
}

#[derive(Default)]
struct Known {
    opens: Option<Opens>,
    /// Why it doesn't work, when `opens` is another Bex that can't be started.
    dead: Option<Dead>,
    /// The copies of Bex that Windows is looking for right now. For a server that is off that takes 20 seconds, and
    /// nobody has to ask twice.
    looking_for: Vec<PathBuf>,
    /// Why the last change was not made.
    problem: Option<SharedString>,
    /// How often it was asked. An answer that was overtaken by a later one is old.
    asked: usize,
}

/// What became of a change.
pub(crate) struct Answer {
    /// Who has it now, if Windows said so.
    pub(crate) opens: Option<Opens>,
    /// Why the change was not made.
    pub(crate) problem: Option<Error>,
}

/// Asks Windows, away from the main thread, and draws the page again when the answer is another one than before.
pub(crate) fn look(cx: &mut App) {
    for switch in Switch::ALL {
        change(switch, || Ok(()), cx).detach();
    }
}

/// Changes who has it, away from the main thread, and says how that ended.
pub(crate) fn change(
    switch: Switch,
    change: impl FnOnce() -> Result<()> + Send + 'static,
    cx: &mut App,
) -> Task<Answer> {
    let known = Switches::of(switch, cx);
    known.asked += 1;
    let number = known.asked;
    let asked = cx.background_spawn(async move {
        let problem = change().err();
        (switch.opens(), problem)
    });
    cx.spawn(async move |cx| {
        let (opens, problem) = asked.await;
        let problem = problem.or_else(|| opens.as_ref().err().cloned());
        if let Some(error) = &problem {
            log::warn!("{switch:?}: {error}");
        }
        let answer = Answer {
            opens: opens.ok(),
            problem,
        };
        cx.update(|cx| {
            let known = Switches::of(switch, cx);
            if known.asked == number {
                if known.opens != answer.opens {
                    known.opens = answer.opens.clone();
                    known.dead = None;
                }
                known.problem = answer.problem.as_ref().map(|error| explain(switch, error));
                settings_rows_changed(cx);
            }
            if let Some(Opens::OtherBex(exe)) = &answer.opens {
                look_for(switch, exe.clone(), cx);
            }
        });
        answer
    })
}

/// Whether the copy of Bex that has it can be started. It can take long, so the row and the card are corrected when the
/// answer is there.
fn look_for(switch: Switch, exe: PathBuf, cx: &mut App) {
    let known = Switches::of(switch, cx);
    if known.looking_for.contains(&exe) {
        return;
    }
    known.looking_for.push(exe.clone());
    let file = exe.clone();
    let looking = cx.background_spawn(async move { win_e::dead(&file) });
    cx.spawn(async move |cx| {
        let dead = looking.await;
        cx.update(|cx| {
            let known = Switches::of(switch, cx);
            known.looking_for.retain(|other| *other != exe);
            if matches!(&known.opens, Some(Opens::OtherBex(other)) if *other == exe) {
                known.dead = dead;
                settings_rows_changed(cx);
                if switch == Switch::WinE {
                    offer::found(&exe, dead, cx);
                }
            }
        });
    })
    .detach();
}

pub(crate) fn row(switch: Switch, cx: &App) -> SettingRow {
    let known = cx.try_global::<Switches>();
    let known = known.map(|known| &known.0[switch as usize]);
    let opens = known.and_then(|known| known.opens.as_ref());
    let dead = known.and_then(|known| known.dead);
    let problem = known.and_then(|known| known.problem.clone());
    let row = match switch {
        Switch::WinE => SettingRow::new("wine", "Open Bex with Win+E"),
        Switch::Folders => SettingRow::new("otherapps", "Open folders from other apps in Bex"),
    };
    row.explanation(problem.unwrap_or_else(|| explanation(switch, opens, dead)))
        .switch(opens == Some(&Opens::ThisBex), move |on, _, cx| {
            if switch == Switch::WinE {
                offer::answered_in_settings(cx);
            }
            let turn = if on {
                Switch::turn_on
            } else {
                Switch::turn_off
            };
            change(switch, move || turn(switch), cx).detach();
        })
}

/// The sentence below the name: what the person has to know before they change it.
fn explanation(switch: Switch, opens: Option<&Opens>, dead: Option<Dead>) -> SharedString {
    let folders = switch == Switch::Folders;
    match opens {
        Some(Opens::OtherBex(exe)) => {
            let now = match (dead, folders) {
                (None, false) => "Win+E opens another copy of Bex now",
                (Some(Dead::Gone), false) => {
                    "Win+E doesn't work now: the copy of Bex that it opens is gone"
                }
                (Some(Dead::Away), false) => {
                    "Win+E doesn't work now: it opens a copy of Bex that can't be reached"
                }
                (None, true) => "Other apps open folders in another copy of Bex now",
                (Some(Dead::Gone), true) => {
                    "Other apps can't open folders now: the copy of Bex that they open is gone"
                }
                (Some(Dead::Away), true) => {
                    "Other apps can't open folders now: they open a copy of Bex that can't be reached"
                }
            };
            let (exe, mark) = (exe.display(), if dead.is_some() { "," } else { ":" });
            format!("{now}{mark} {exe}. Turn this on to open this one instead.").into()
        }
        Some(Opens::Other(program)) => {
            let program = if program.is_empty() {
                "another program"
            } else {
                program
            };
            let now = if folders {
                format!("Other apps open folders in {program} now.")
            } else {
                format!("Win+E opens {program} now.")
            };
            format!("{now} Turning this on replaces that, and turning it off puts it back.").into()
        }
        // Whoever turns it on has read no more than this line. An alert on a company PC must not be the first they hear.
        None | Some(Opens::FileExplorer) if folders => "Also \u{201c}Show in folder\u{201d} in a \
            browser. On a company PC, ask IT first: security software may report it."
            .into(),
        None | Some(Opens::FileExplorer) => "Also the File Explorer button on the taskbar. On a \
            company PC, ask IT first: security software may report it."
            .into(),
        Some(Opens::ThisBex) if folders => "File Explorer still opens folders on the desktop and \
            its own. Turn this off before you delete bex.exe, or other apps can't open folders."
            .into(),
        Some(Opens::ThisBex) => {
            "Also the File Explorer button on the taskbar, not the one in Start. \
            Turn this off before you delete bex.exe, or Win+E stops working."
                .into()
        }
    }
}

/// Why it did not work.
pub fn explain(switch: Switch, error: &Error) -> SharedString {
    match (error.kind(), error.text()) {
        (ErrorKind::AccessDenied, _) => "Windows doesn't let Bex change this. It may be locked by your company.".into(),
        (ErrorKind::TooLong, _) if switch == Switch::WinE => {
            "Windows can't open bex.exe with Win+E from a path this long. Move it to a folder with a shorter one.".into()
        }
        (ErrorKind::TooLong, _) => {
            "Windows can't start bex.exe from a path this long. Move it to a folder with a shorter one.".into()
        }
        (ErrorKind::Unsupported, _) => {
            let place = match win_e::place() {
                Ok(ExePlace::Temporary) => "a temporary folder".into(),
                Ok(ExePlace::Network(name) | ExePlace::Removable(name)) => name,
                _ => "a place that may go away".into(),
            };
            format!(
                "bex.exe runs from {place}, and without it other apps can't open folders. \
                Copy it to a folder on this PC and start it there."
            )
            .into()
        }
        (_, Some(text)) => format!("Windows couldn't change this. {}", text.trim()).into(),
        (_, None) => "Windows couldn't change this.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_has_the_key_is_said_first() {
        let other = explanation(
            Switch::WinE,
            Some(&Opens::Other("Files.App.Launcher.exe".into())),
            None,
        );
        assert!(other.starts_with("Win+E opens Files.App.Launcher.exe now. "));
        let other = explanation(Switch::WinE, Some(&Opens::Other(String::new())), None);
        assert!(other.starts_with("Win+E opens another program now. "));
        let copy = explanation(
            Switch::WinE,
            Some(&Opens::OtherBex(r"D:\Bex\bex.exe".into())),
            None,
        );
        assert!(copy.contains(r"another copy of Bex now: D:\Bex\bex.exe. "));
        assert_eq!(
            explanation(Switch::WinE, None, None),
            explanation(Switch::WinE, Some(&Opens::FileExplorer), None)
        );
        let copy = Opens::OtherBex(r"T:\bex.exe".into());
        assert_eq!(
            explanation(Switch::WinE, Some(&copy), Some(Dead::Gone)),
            r"Win+E doesn't work now: the copy of Bex that it opens is gone, T:\bex.exe. Turn this on to open this one instead."
        );
        assert_eq!(
            explanation(Switch::WinE, Some(&copy), Some(Dead::Away)),
            r"Win+E doesn't work now: it opens a copy of Bex that can't be reached, T:\bex.exe. Turn this on to open this one instead."
        );
    }

    #[test]
    fn each_warning_comes_when_it_is_of_use() {
        let off = explanation(Switch::WinE, Some(&Opens::FileExplorer), None);
        assert!(off.contains("ask IT first"));
        let on = explanation(Switch::WinE, Some(&Opens::ThisBex), None);
        assert!(on.contains("before you delete bex.exe, or Win+E stops working."));
    }

    #[test]
    fn folders_have_their_own_words() {
        let say = |opens: Opens, dead| explanation(Switch::Folders, Some(&opens), dead);
        assert!(say(Opens::FileExplorer, None).contains("ask IT first"));
        assert!(say(Opens::ThisBex, None).contains("before you delete bex.exe"));
        assert_eq!(
            say(Opens::Other("Files.App.Launcher.exe".into()), None),
            "Other apps open folders in Files.App.Launcher.exe now. Turning this on replaces that, and turning it off puts it back."
        );
        assert_eq!(
            say(Opens::OtherBex(r"T:\bex.exe".into()), Some(Dead::Gone)),
            r"Other apps can't open folders now: the copy of Bex that they open is gone, T:\bex.exe. Turn this on to open this one instead."
        );
    }
}
