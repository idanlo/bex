//! When Bex looks for a newer version, and what it says about it. How it is done is in `bex-update`.
//!
//! A build that was given no address has none of this: [`init`] and [`begin`] do nothing.

use std::{io::Write as _, time::Duration};

use bex_platform::process;
use bex_update::{BUILT_IN, Look, Source, State, Version};
use bex_workbench::{
    AppSettings, AppState, SettingRow, SettingsSection, offer_update, register_settings_rows,
    restart, settings_rows_changed,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, Global};

/// So long after the first window. Bex has settled then, and the person has begun what they came for.
const FIRST_LOOK: Duration = Duration::from_secs(10);
/// For a Bex that stays open.
const AGAIN: Duration = Duration::from_secs(24 * 60 * 60);

struct Updates {
    source: Source,
    state: State,
    /// Somebody is looking right now.
    busy: bool,
}

impl Global for Updates {}

/// Answers an older Bex that wants to know whether this `bex.exe` starts, and ends the process.
pub fn say_version_if_asked() {
    if std::env::args_os().nth(1).as_deref() != Some(bex_update::VERSION_QUESTION.as_ref()) {
        return;
    }
    process::write_to_console_of_parent();
    let said = writeln!(std::io::stdout(), "{}", bex_update::version());
    std::process::exit(if said.is_ok() { 0 } else { 1 });
}

/// Adds the lines to Settings, About.
pub fn init(cx: &mut App) {
    let Some(source) = BUILT_IN else { return };
    cx.set_global(Updates {
        source,
        state: State::Unknown,
        busy: false,
    });
    register_settings_rows(SettingsSection::About, rows, cx);
}

/// The first window is there. Looks once Bex has settled, and then once a day.
pub fn begin(cx: &mut App) {
    // The constant, and not whether there is an `Updates`: so the compiler leaves all of it out of a build without an
    // address.
    if BUILT_IN.is_none() {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST_LOOK).await;
        // Also when updating is off: it may have been on before.
        let tidying = std::thread::Builder::new().name("bex-update".into());
        let tidying = tidying.spawn(|| {
            process::wait_for_first_frame();
            process::give_way();
            bex_update::tidy();
        });
        if let Err(error) = tidying {
            log::warn!("update: no thread: {error}");
        }
        loop {
            cx.update(|cx| {
                if AppSettings::get(cx).updates {
                    look(false, cx);
                }
            });
            cx.background_executor().timer(AGAIN).await;
        }
    })
    .detach();
}

/// Looks for a newer version. `by_hand`: also when the one that is there didn't start here before.
fn look(by_hand: bool, cx: &mut App) {
    let skip = (AppState::get(cx).failed_update.clone()).filter(|_| !by_hand);
    let updates = cx.global_mut::<Updates>();
    if std::mem::replace(&mut updates.busy, true) {
        return;
    }
    let source = updates.source;
    let newer_than = match updates.state {
        State::Ready(version) => version,
        _ => Version::of_this_bex(),
    };
    let (tell, mut told) = mpsc::unbounded();
    let looking = std::thread::Builder::new().name("bex-update".into());
    let looking = looking.spawn(move || {
        process::give_way();
        let look = Look {
            source,
            newer_than,
            skip: skip.as_deref(),
        };
        let end = look.run(&|state| {
            tell.unbounded_send((state, false)).ok();
        });
        tell.unbounded_send((end, true)).ok();
    });
    if let Err(error) = looking {
        log::warn!("update: no thread: {error}");
        hear(State::Failed, true, cx);
        return;
    }
    cx.spawn(async move |cx| {
        while let Some((state, is_end)) = told.next().await {
            cx.update(|cx| hear(state, is_end, cx));
        }
    })
    .detach();
}

fn hear(state: State, is_end: bool, cx: &mut App) {
    let updates = cx.global_mut::<Updates>();
    updates.busy = !is_end;
    // What is in place stays the news until there is something newer.
    if !matches!(updates.state, State::Ready(_)) || matches!(state, State::Ready(_)) {
        updates.state = state.clone();
    }
    match state {
        State::Ready(version) => offer_update(version.to_string(), cx),
        State::DoesNotStart { sha256, .. } => {
            AppState::update(cx, |state| state.failed_update = Some(sha256));
        }
        _ => {}
    }
    settings_rows_changed(cx);
}

fn rows(cx: &App) -> Vec<SettingRow> {
    let updates = cx.global::<Updates>();
    let host = updates.source.host();
    let on = AppSettings::get(cx).updates;
    let switch = SettingRow::new("updates", "Update Bex by itself")
        .explanation(if on {
            format!("Once a day Bex asks {host} for a newer version.")
        } else {
            format!("Bex asks {host} only when you press the button.")
        })
        .switch(on, |on, _, cx| {
            AppSettings::update(cx, |settings| settings.updates = on);
            if on {
                look(false, cx);
            }
        });
    let (now, more) = in_words(&updates.state, host);
    let state = SettingRow::new("updatestate", now);
    let state = match more {
        Some(more) => state.explanation(more),
        None => state,
    };
    let state = if matches!(updates.state, State::Ready(_)) {
        state.button("restart", "Restart", |_, cx| restart(cx))
    } else {
        state.button("checkforupdates", "Check for updates", |_, cx| {
            look(true, cx)
        })
    };
    vec![switch, state]
}

/// What About says, and what there is to add.
fn in_words(state: &State, host: &str) -> (String, Option<&'static str>) {
    const SAME: &str = "Nothing was changed.";
    let line = |text: &str| (text.to_owned(), None);
    match state {
        State::Unknown => line("Not checked for updates yet"),
        State::Asking => line("Looking for a newer version\u{2026}"),
        State::Fetching(version) => (format!("Getting Bex {version}\u{2026}"), None),
        State::Newest => line("This is the newest version"),
        State::Ready(version) => (format!("Bex {version} is ready. Restart to update."), None),
        State::TemporaryPlace => (
            "Bex can\u{2019}t update itself here".into(),
            Some(
                "It runs from a temporary folder. Copy bex.exe to a folder on this PC and start it there.",
            ),
        ),
        State::LockedPlace => (
            "Bex can\u{2019}t update itself here".into(),
            Some("You may not change the folder that bex.exe is in."),
        ),
        State::NoServer => (
            format!("{host} can\u{2019}t be reached, or has no update"),
            Some(SAME),
        ),
        State::NotSigned => (
            format!("What {host} offers isn\u{2019}t signed for this Bex"),
            Some(SAME),
        ),
        State::Damaged(version) => (
            format!("Bex {version} didn\u{2019}t arrive as it was signed"),
            Some(SAME),
        ),
        State::DoesNotStart { version, .. } => (
            format!("Bex {version} doesn\u{2019}t start on this PC"),
            Some(SAME),
        ),
        State::NotForThisPc(version) => (
            format!("Bex {version} isn\u{2019}t there for this kind of processor"),
            Some(SAME),
        ),
        State::Failed => (
            "The update didn\u{2019}t work".into(),
            Some("Nothing was changed. Bex\u{2019}s log says why."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every build that wasn't told whom to ask, such as this one.
    #[gpui::test]
    fn a_build_without_an_address_has_nothing_of_it(cx: &mut gpui::TestAppContext) {
        assert!(BUILT_IN.is_none());
        cx.update(|cx| {
            // Without the globals of Settings, so it would fail if it added something there.
            init(cx);
            begin(cx);
            assert!(!cx.has_global::<Updates>());
        });
    }

    #[test]
    fn about_names_the_server_and_the_version() {
        let version: Version = "0.1.8".parse().unwrap();
        let words = |state| in_words(&state, "updates.example").0;
        assert_eq!(
            words(State::Ready(version)),
            "Bex 0.1.8 is ready. Restart to update."
        );
        assert_eq!(
            words(State::NoServer),
            "updates.example can\u{2019}t be reached, or has no update"
        );
    }
}
