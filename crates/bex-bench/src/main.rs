//! `BexBench`: compares Bex with File Explorer on the PC it runs on, for numbers that can be published.
//!
//! It measures every program from outside and in the same way: from a key, a click or the creation of a process to
//! pixels on the screen, or to the end of a process. The method is in `docs/testing/benchmark.md`, which is published
//! beside the numbers; keep the two in step.
//!
//! It writes only to one folder of its own ([`data::Home`]) and to the results folder it is given, and cleans up after
//! itself: also after Ctrl+C and after a failure.

#![cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "the Mac builds it only for the tests of the parts that are the same everywhere"
    )
)]

mod data;
mod html;
mod report;
mod stop;
#[cfg(windows)]
mod win;

use std::{ffi::OsString, path::PathBuf, process::ExitCode};

/// Why something was not measured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fail {
    pub why: String,
    /// Not a failure of anything: the person wants to stop.
    pub stopped: bool,
}

impl Fail {
    pub fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            stopped: false,
        }
    }

    pub fn stopped() -> Self {
        Self {
            why: "stopped by the person".into(),
            stopped: true,
        }
    }
}

const HELP: &str = "\
Compares Bex with File Explorer on this PC. Without options: a normal run, 15 to 20 minutes.

  --quick               a short run. For a first look, not for publishing
  --small               smaller files to copy and pack: needs 1.8 GB of free disk instead of 2.8 GB
  --bex FILE            bex.exe, if it is not beside this program or one folder up
  --data FOLDER         where the test data goes: into a new folder \"BexBench\" in there. It is removed at the end.
                        Without it: %LOCALAPPDATA%\\BexBench
  --share FOLDER        also measure on this network folder: \\\\server\\share\\folder. The kit makes a folder
                        \"BexBench\" in it and removes it at the end
  --also \"NAME=FILE\"    also measure another explorer: start with a folder, memory, doing nothing. Repeatable
  --results FOLDER      where the results go. Without it: into \"results\" beside this program
  --first-start         right after a restart of the PC: only the first start of each program
  --only LIST           only these parts, with commas: start, open, sort, idle, copy, zip, share
  --clean               only remove what an earlier run may have left behind
  --method FILE         only write the page about how it measures into this file
";

/// What to do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub quick: bool,
    pub small: bool,
    pub first_start: bool,
    pub clean: bool,
    pub bex: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub share: Option<PathBuf>,
    pub results: Option<PathBuf>,
    /// Names and programs.
    pub also: Vec<(String, PathBuf)>,
    pub only: Vec<String>,
}

const PARTS: [&str; 7] = ["start", "open", "sort", "idle", "copy", "zip", "share"];

impl Options {
    fn read(arguments: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let mut options = Self::default();
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            let name = argument.to_string_lossy().into_owned();
            let mut value = || {
                arguments
                    .next()
                    .ok_or_else(|| format!("{name} needs something after it"))
            };
            match name.as_str() {
                "--quick" => options.quick = true,
                "--small" => options.small = true,
                "--first-start" => options.first_start = true,
                "--clean" => options.clean = true,
                "--bex" => options.bex = Some(value()?.into()),
                "--data" => options.data = Some(value()?.into()),
                "--share" => options.share = Some(value()?.into()),
                "--results" => options.results = Some(value()?.into()),
                "--also" => {
                    let value = value()?;
                    let text = value.to_str().ok_or("--also is not text")?;
                    let (name, file) = text
                        .split_once('=')
                        .ok_or("--also looks like \"Name=C:\\folder\\app.exe\"")?;
                    if name.trim().is_empty() || !file.to_lowercase().ends_with(".exe") {
                        return Err("--also looks like \"Name=C:\\folder\\app.exe\"".into());
                    }
                    options.also.push((name.trim().into(), file.trim().into()));
                }
                "--only" => {
                    let value = value()?;
                    options.only.extend(
                        value
                            .to_string_lossy()
                            .split(',')
                            .map(|part| part.trim().to_lowercase()),
                    );
                    if let Some(strange) = options
                        .only
                        .iter()
                        .find(|part| !PARTS.contains(&part.as_str()))
                    {
                        return Err(format!("there is no part \"{strange}\""));
                    }
                }
                other => return Err(format!("unknown option {other}")),
            }
        }
        Ok(options)
    }

    pub fn wants(&self, part: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|only| only == part)
    }
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    #[cfg(windows)]
    if arguments
        .first()
        .is_some_and(|first| first == win::engines::FLAG)
    {
        return match win::engines::main(arguments.into_iter().skip(1).collect()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                if let Some(file) = std::env::var_os(win::engines::WHY) {
                    let _ = std::fs::write(file, why);
                }
                ExitCode::from(20)
            }
        };
    }
    if arguments
        .iter()
        .any(|argument| ["--help", "-h", "/?"].iter().any(|help| argument == help))
    {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    // Also on the Mac, where `tools/bench-kit` makes the page for the kit with it.
    if let [first, file] = arguments.as_slice()
        && first == "--method"
    {
        return match std::fs::write(file, html::method()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("the page can't be written: {e}");
                ExitCode::from(1)
            }
        };
    }
    let options = match Options::read(arguments.into_iter()) {
        Ok(options) => options,
        Err(problem) => {
            eprintln!("{problem}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    run(options)
}

#[cfg(windows)]
fn run(options: Options) -> ExitCode {
    win::run::main(options)
}

/// The Mac only builds it and tests the parts that are the same everywhere.
#[cfg(not(windows))]
fn run(options: Options) -> ExitCode {
    let amounts = if options.quick {
        data::Amounts::QUICK
    } else if options.small {
        data::Amounts::SMALL
    } else {
        data::Amounts::NORMAL
    };
    eprintln!(
        "BexBench runs on Windows only ({amounts:?}, {} parts)",
        PARTS.iter().filter(|p| options.wants(p)).count()
    );
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(all: &[&str]) -> Result<Options, String> {
        Options::read(all.iter().map(OsString::from))
    }

    #[test]
    fn options() {
        let options = read(&[
            "--quick",
            "--share",
            r"\\server\share\x",
            "--also",
            r"Other = C:\a b\other.exe",
        ])
        .unwrap();
        assert!(options.quick && !options.small && options.wants("sort"));
        assert_eq!(options.share, Some(PathBuf::from(r"\\server\share\x")));
        assert_eq!(
            options.also,
            [("Other".to_owned(), PathBuf::from(r"C:\a b\other.exe"))]
        );
        let options = read(&["--only", "start, Open"]).unwrap();
        assert!(options.wants("open") && !options.wants("copy"));
    }

    #[test]
    fn mistakes_are_said() {
        for wrong in [
            &["--share"][..],
            &["--also", "x"],
            &["--only", "games"],
            &["x"],
        ] {
            assert!(read(wrong).is_err(), "{wrong:?}");
        }
    }
}
