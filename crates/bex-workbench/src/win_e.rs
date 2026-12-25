//! "Open Bex with Win+E": the row in Settings, and what it shares with the card of the first start ([`crate::offer`]).
//!
//! Windows keeps this setting, not Bex, so it is asked whenever the page comes to the front. Whoever changes it, the
//! answer lands here, so that the row and the card never say two different things.

use std::path::PathBuf;

use bex_core::error::{Error, ErrorKind, Result};
use bex_platform::win_e::{self, Dead, Opens};
use gpui::{App, AppContext as _, Global, SharedString, Task};

use crate::{SettingRow, offer, settings_rows_changed};

const ID: &str = "wine";
const NAME: &str = "Open Bex with Win+E";

/// What Windows answered last.
#[derive(Default)]
struct WinE {
    opens: Option<Opens>,
    /// Why Win+E doesn't work, when `opens` is another Bex that can't be started.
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
    /// Who has the key now, if Windows said so.
    pub(crate) opens: Option<Opens>,
    /// Why the change was not made.
    pub(crate) problem: Option<Error>,
}

impl Global for WinE {}

/// Asks Windows, away from the main thread, and draws the page again when the answer is another one than before.
pub(crate) fn look(cx: &mut App) {
    change(|| Ok(()), cx).detach();
}

/// Changes who has the key, away from the main thread, and says how that ended.
pub(crate) fn change(
    change: impl FnOnce() -> Result<()> + Send + 'static,
    cx: &mut App,
) -> Task<Answer> {
    let known = cx.default_global::<WinE>();
    known.asked += 1;
    let number = known.asked;
    let asked = cx.background_spawn(async move {
        let problem = change().err();
        (win_e::opens(), problem)
    });
    cx.spawn(async move |cx| {
        let (opens, problem) = asked.await;
        let problem = problem.or_else(|| opens.as_ref().err().cloned());
        if let Some(error) = &problem {
            log::warn!("Win+E: {error}");
        }
        let answer = Answer {
            opens: opens.ok(),
            problem,
        };
        cx.update(|cx| {
            let known = cx.global_mut::<WinE>();
            if known.asked == number {
                if known.opens != answer.opens {
                    known.opens = answer.opens.clone();
                    known.dead = None;
                }
                known.problem = answer.problem.as_ref().map(explain);
                settings_rows_changed(cx);
            }
            if let Some(Opens::OtherBex(exe)) = &answer.opens {
                look_for(exe.clone(), cx);
            }
        });
        answer
    })
}

/// Whether the copy of Bex that has the key can be started. It can take long, so the row and the card are corrected when the answer is
/// there.
fn look_for(exe: PathBuf, cx: &mut App) {
    let known = cx.default_global::<WinE>();
    if known.looking_for.contains(&exe) {
        return;
    }
    known.looking_for.push(exe.clone());
    let file = exe.clone();
    let looking = cx.background_spawn(async move { win_e::dead(&file) });
    cx.spawn(async move |cx| {
        let dead = looking.await;
        cx.update(|cx| {
            let known = cx.global_mut::<WinE>();
            known.looking_for.retain(|other| *other != exe);
            if matches!(&known.opens, Some(Opens::OtherBex(other)) if *other == exe) {
                known.dead = dead;
                settings_rows_changed(cx);
                offer::found(&exe, dead, cx);
            }
        });
    })
    .detach();
}

pub(crate) fn row(cx: &App) -> SettingRow {
    let known = cx.try_global::<WinE>();
    let opens = known.and_then(|known| known.opens.as_ref());
    let dead = known.and_then(|known| known.dead);
    let problem = known.and_then(|known| known.problem.clone());
    SettingRow::new(ID, NAME)
        .explanation(problem.unwrap_or_else(|| explanation(opens, dead)))
        .switch(opens == Some(&Opens::ThisBex), |on, _, cx| {
            offer::answered_in_settings(cx);
            change(if on { win_e::turn_on } else { win_e::turn_off }, cx).detach();
        })
}

/// The sentence below the name: what the person has to know before they change it.
fn explanation(opens: Option<&Opens>, dead: Option<Dead>) -> SharedString {
    match opens {
        Some(Opens::OtherBex(exe)) => {
            let now = match dead {
                None => "Win+E opens another copy of Bex now",
                Some(Dead::Gone) => "Win+E doesn't work now: the copy of Bex that it opens is gone",
                Some(Dead::Away) => {
                    "Win+E doesn't work now: it opens a copy of Bex that can't be reached"
                }
            };
            let (exe, mark) = (exe.display(), if dead.is_some() { "," } else { ":" });
            format!("{now}{mark} {exe}. Turn this on to open this one instead.").into()
        }
        Some(Opens::Other(program)) => format!(
            "Win+E opens {} now. Turning this on replaces that, and turning it off puts it back.",
            if program.is_empty() {
                "another program"
            } else {
                program
            }
        )
        .into(),
        // Whoever turns it on has read no more than this line. An alert on a company PC must not be the first they hear.
        None | Some(Opens::FileExplorer) => "Also the File Explorer button on the taskbar. On a \
            company PC, ask IT first: security software may report it."
            .into(),
        Some(Opens::ThisBex) => {
            "Also the File Explorer button on the taskbar, not the one in Start. \
            Turn this off before you delete bex.exe, or Win+E stops working."
                .into()
        }
    }
}

/// Why it did not work.
pub(crate) fn explain(error: &Error) -> SharedString {
    match (error.kind(), error.text()) {
        (ErrorKind::AccessDenied, _) => "Windows doesn't let Bex change this. It may be locked by your company.".into(),
        (ErrorKind::TooLong, _) => {
            "Windows can't open bex.exe with Win+E from a path this long. Move it to a folder with a shorter one.".into()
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
        let other = explanation(Some(&Opens::Other("Files.App.Launcher.exe".into())), None);
        assert!(other.starts_with("Win+E opens Files.App.Launcher.exe now. "));
        let other = explanation(Some(&Opens::Other(String::new())), None);
        assert!(other.starts_with("Win+E opens another program now. "));
        let copy = explanation(Some(&Opens::OtherBex(r"D:\Bex\bex.exe".into())), None);
        assert!(copy.contains(r"another copy of Bex now: D:\Bex\bex.exe. "));
        assert_eq!(
            explanation(None, None),
            explanation(Some(&Opens::FileExplorer), None)
        );
        let copy = Opens::OtherBex(r"T:\bex.exe".into());
        assert_eq!(
            explanation(Some(&copy), Some(Dead::Gone)),
            r"Win+E doesn't work now: the copy of Bex that it opens is gone, T:\bex.exe. Turn this on to open this one instead."
        );
        assert_eq!(
            explanation(Some(&copy), Some(Dead::Away)),
            r"Win+E doesn't work now: it opens a copy of Bex that can't be reached, T:\bex.exe. Turn this on to open this one instead."
        );
    }

    #[test]
    fn each_warning_comes_when_it_is_of_use() {
        let off = explanation(Some(&Opens::FileExplorer), None);
        assert!(off.contains("ask IT first"));
        let on = explanation(Some(&Opens::ThisBex), None);
        assert!(on.contains("before you delete bex.exe, or Win+E stops working."));
    }
}
