//! The command line for an installer: `--win-e=on`, `--folders=off`, `--restore-windows`. They do what the switches in
//! Settings do, show no window, and leave a Bex that runs alone.
//!
//! The process ends with 0 when all of it worked, with 1 when some of it didn't, and with 2, having done nothing, when an
//! argument makes no sense. What went wrong is on the standard error output.

use std::io::Write as _;

use bex_core::error::Result;
use bex_platform::win_e::{FROM_WINDOWS, Switch};
use bex_settings::{DataFolder, WinEOffer};
use bex_workbench::SavedFiles;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    On(Switch),
    Off(Switch),
    /// Off, for an uninstaller.
    Back(Switch),
}

impl Change {
    fn make(self) -> Result<()> {
        match self {
            Self::On(switch) => switch.turn_on(),
            Self::Off(switch) => switch.turn_off(),
            Self::Back(switch) => switch.put_back(),
        }
    }

    /// Whoever chose in an installer isn't asked again by the card at the first start, whatever the choice was and whether
    /// Windows took it. An uninstaller asks nothing.
    fn answers_the_card(self) -> bool {
        matches!(self, Self::On(Switch::WinE) | Self::Off(Switch::WinE))
    }

    fn switch(self) -> Switch {
        let (Self::On(switch) | Self::Off(switch) | Self::Back(switch)) = self;
        switch
    }
}

fn name(switch: Switch) -> &'static str {
    match switch {
        Switch::WinE => "--win-e",
        Switch::Folders => "--folders",
    }
}

/// Ends the process if it was started for this.
pub fn change_if_asked() {
    let arguments = std::env::args_os().skip(1);
    let arguments: Vec<_> = arguments
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let code = match read(&arguments) {
        None => return,
        Some(Err(argument)) => {
            say(&format!(
                "{argument}: not known here. --win-e=on, --win-e=off, --folders=on, --folders=off, --restore-windows"
            ));
            2
        }
        Some(Ok(changes)) => {
            if changes.iter().any(|change| change.answers_the_card()) {
                let files = SavedFiles::read(&DataFolder::open());
                files.remember_offer(WinEOffer::Answered);
                files.flush();
            }
            let mut code = 0;
            for change in changes {
                if let Err(error) = change.make() {
                    let switch = change.switch();
                    let why = bex_workbench::why_not_switched(switch, &error);
                    say(&format!("{}: {why}", name(switch)));
                    code = 1;
                }
            }
            code
        }
    };
    std::process::exit(code);
}

/// The changes in their order, or the first argument that has no place beside them. `None` when none is asked for.
fn read(arguments: &[String]) -> Option<std::result::Result<Vec<Change>, &str>> {
    const RESTORE: &str = "--restore-windows";
    let is_ours = |argument: &String| {
        let before = argument.split('=').next().unwrap_or_default();
        before == RESTORE || Switch::ALL.iter().any(|switch| name(*switch) == before)
    };
    // What follows that one is the path of a folder, whatever it is called.
    let is_folder = arguments.first().is_some_and(|first| first == FROM_WINDOWS);
    if is_folder || !arguments.iter().any(is_ours) {
        return None;
    }
    let mut changes = Vec::new();
    for argument in arguments {
        let switch = |on: &str| {
            let of = |switch: &Switch| argument.strip_prefix(name(*switch)) == Some(on);
            Switch::ALL.into_iter().find(of)
        };
        if argument == RESTORE {
            changes.extend(Switch::ALL.map(Change::Back));
        } else if let Some(switch) = switch("=on") {
            changes.push(Change::On(switch));
        } else if let Some(switch) = switch("=off") {
            changes.push(Change::Off(switch));
        } else {
            return Some(Err(argument));
        }
    }
    Some(Ok(changes))
}

/// A program with windows has no place to write to unless whoever started it gave it one, or has a console.
fn say(line: &str) {
    bex_platform::process::write_to_console_of_parent();
    writeln!(std::io::stderr(), "bex.exe {line}").ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installer_says_what_it_wants() {
        let read = |line: &str| {
            let arguments: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
            read(&arguments).map(|changes| changes.map_err(str::to_owned))
        };
        use Change::*;
        use Switch::{Folders, WinE};
        for start in ["", "--gallery", r"C:\work", r"--from-windows C:\work"] {
            assert_eq!(read(start), None, "{start}");
        }
        assert_eq!(read("--from-windows --restore-windows"), None);
        let both = read("--win-e=on --folders=off");
        assert_eq!(both, Some(Ok(vec![On(WinE), Off(Folders)])));
        let back = read("--restore-windows");
        assert_eq!(back, Some(Ok(vec![Back(WinE), Back(Folders)])));
        for (line, wrong) in [
            ("--folders", "--folders"),
            ("--win-e=yes", "--win-e=yes"),
            (r"--win-e=on C:\work", r"C:\work"),
        ] {
            assert_eq!(read(line), Some(Err(wrong.into())));
        }
    }

    #[test]
    fn who_chose_about_win_e_is_not_asked_by_the_card() {
        for (change, answers) in [
            (Change::On(Switch::WinE), true),
            (Change::Off(Switch::WinE), true),
            (Change::Back(Switch::WinE), false),
            (Change::On(Switch::Folders), false),
        ] {
            assert_eq!(change.answers_the_card(), answers, "{change:?}");
        }
    }
}
