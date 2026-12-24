//! `term`: shells in a terminal without a window.

mod bench;
mod check;
mod keys_seen;

use std::{
    io::Write,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, ErrorKind},
    location::Location,
    path::LocalPath,
};
use bex_term::{
    Activity, Launch, News, Options, Screen, Session, Shell, ShellKind, Size, Status,
    keys::{self, Action, Mods},
    shells,
};

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "term",
    usage: "shells | run <shell> [-c COMMAND] | bench [shell] | flood | keys | check [shell]   [--size COLUMNSxROWS] [--folder PLACE]",
    about: "shells: what is installed, the default first.\n\
            run: runs a command, or types what comes on standard input line by line, and prints the screen with its \n\
            history when the shell ends. --cells adds what the terminal knows about each line that isn't plain.\n\
            bench: how fast output is read, how long a frame waits for it, and how much memory it takes. --mb N\n\
            flood: prints --mb N of numbered lines in large pieces, for bench and for other terminals.\n\
            keys: prints what a program gets of the keys that are pressed, until a Q. --raw: as bytes, as for \n\
            programs from Unix.\n\
            check: starts the shell and tries everything the Terminal tab needs of it. --only keys, paste, long,\n\
            prompts, limits or shares tries only that.\n\
            <shell> is an id such as pwsh, powershell or cmd, or a command line. It is the default without it.",
    run,
};

/// Longer than anything here should take.
const LONG: Duration = Duration::from_secs(20);

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let what = args.word("what to do")?;
    let command = args.option::<String>("-c")?;
    let size = match args.option::<String>("--size")? {
        None => Size::new(100, 30),
        Some(text) => text
            .split_once('x')
            .and_then(|(columns, rows)| Some(Size::new(columns.parse().ok()?, rows.parse().ok()?)))
            .ok_or_else(|| Failure::Usage(format!("{text} is not a size like 100x30")))?,
    };
    let folder = match args.option::<String>("--folder")? {
        None => std::env::current_dir()
            .ok()
            .and_then(|folder| LocalPath::from_path(&folder)),
        Some(text) => match Location::parse(&text) {
            Ok(Location::Local(folder)) => Some(folder),
            _ => return Err(Failure::Usage(format!("{text} is not a folder"))),
        },
    };
    let (cells, megabytes) = (args.flag("--cells"), args.option("--mb")?.unwrap_or(100));
    let (raw, only) = (args.flag("--raw"), args.option::<String>("--only")?);
    let wanted = if args.is_empty() {
        None
    } else {
        Some(args.word("a shell")?)
    };
    args.done()?;

    match what.as_str() {
        "shells" => return list(context),
        "flood" => {
            // As it is, and not through the context's writer: that one would count in the measurement.
            bench::write_lines(
                std::io::BufWriter::with_capacity(64 << 10, std::io::stdout()),
                megabytes << 20,
            )?;
            return Ok(());
        }
        "keys" => return keys_seen::run(raw),
        _ => {}
    }
    let start = Instant::now();
    let installed = shells::installed();
    let looking = start.elapsed();
    let found = shells::choose(&installed, wanted.as_deref()).cloned();
    let shell = match (&wanted, found) {
        (Some(wanted), Some(shell)) if ![&shell.id, &shell.name].contains(&wanted) => {
            Shell::custom(wanted, wanted)
        }
        (_, Some(shell)) => shell,
        (Some(wanted), None) => Shell::custom(wanted, wanted),
        (None, None) => return Err(Error::new(ErrorKind::NotFound).into()),
    };
    match what.as_str() {
        "run" => show(context, shell, folder, command, size, cells),
        "bench" => bench::run(context, shell, size, megabytes),
        "check" => {
            writeln!(context.out, "looking for shells took {:.1} ms", ms(looking))?;
            check::run(context, shell, only.as_deref())
        }
        _ => Err(Failure::Usage(format!("term can't {what:?}"))),
    }
}

fn list(context: &mut Context) -> Result<(), Failure> {
    let start = Instant::now();
    let shells = shells::installed();
    let time = start.elapsed();
    for shell in shells {
        let (id, name) = (&shell.id, &shell.name);
        writeln!(context.out, "{id:12} {name:20} {}", shell.program_name())?;
    }
    writeln!(context.out, "took {:.1} ms", ms(time))?;
    Ok(())
}

/// A session with somebody who looks at it, as the window will.
struct Terminal {
    session: Session,
    woken: Receiver<()>,
    screen: Screen,
}

impl Terminal {
    fn start(launch: Launch, size: Size) -> Self {
        let (wake, woken) = channel();
        let session = Session::start(launch, size, Options::default(), move || {
            let _ = wake.send(());
        });
        Self {
            session,
            woken,
            screen: Screen::new(),
        }
    }

    fn look(&mut self) -> News {
        let news = self.session.take_news();
        if news.screen {
            self.session.update(&mut self.screen);
        }
        news
    }

    /// Looks at every change until something is so. Returns whether it came to be in time.
    fn until(&mut self, longest: Duration, mut is: impl FnMut(&Self, &News) -> bool) -> bool {
        let end = Instant::now() + longest;
        loop {
            let news = self.look();
            if is(self, &news) {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.woken.recv_timeout(left) {
                Ok(()) => {}
                Err(_) => return false,
            }
        }
    }

    fn until_prompt(&mut self) -> bool {
        self.until(LONG, |terminal, _| {
            terminal.session.activity() == Activity::Prompt
        })
    }

    /// Types a command and waits for the next prompt. Returns whether one came.
    fn command(&mut self, text: &str) -> bool {
        self.look();
        self.session.input(format!("{text}\r"));
        let mut ran = false;
        let ended = self.until(LONG, |terminal, news| {
            ran |= news.activity;
            (ran && terminal.session.activity() == Activity::Prompt) || terminal.has_ended()
        });
        // The prompt can have come after the last look and before that question.
        self.look();
        ended
    }

    /// Presses a key as the window does.
    fn press(&self, key: &str, mods: Mods) -> Action {
        let action = keys::action(key, mods, self.session.modes(), false);
        if let Action::Send(bytes) = &action {
            self.session.input(bytes.clone());
        }
        action
    }

    fn has_ended(&self) -> bool {
        matches!(self.session.status(), Status::Exited(_) | Status::Failed(_))
    }

    /// The history and the screen.
    fn everything(&self) -> String {
        self.session.select_all();
        let text = self.session.selected_text().unwrap_or_default();
        self.session.clear_selection();
        text
    }
}

fn show(
    context: &mut Context,
    shell: Shell,
    folder: Option<LocalPath>,
    command: Option<String>,
    size: Size,
    cells: bool,
) -> Result<(), Failure> {
    let start = Instant::now();
    let interactive = command.is_none();
    let mut terminal = Terminal::start(
        Launch {
            command,
            ..Launch::new(shell, folder)
        },
        size,
    );
    if interactive {
        for line in std::io::stdin().lines() {
            // Shells that don't tell where their prompts are get everything at once.
            terminal.until(Duration::from_secs(5), |terminal, _| {
                terminal.session.activity() == Activity::Prompt
            });
            if !terminal.command(&line?) && terminal.has_ended() {
                break;
            }
        }
    }
    terminal.until(Duration::from_secs(600), |terminal, _| terminal.has_ended());
    let time = start.elapsed();
    let out = &mut context.out;
    writeln!(out, "{}", terminal.everything())?;
    if cells {
        print_cells(out, &terminal.screen)?;
    }
    let session = &terminal.session;
    let title = session.title().unwrap_or_default();
    let folder = session.folder().map(|folder| folder.display().into_owned());
    writeln!(
        out,
        "---\n{:?} after {:.0} ms, title {title:?}, folder {}",
        session.status(),
        ms(time),
        folder.as_deref().unwrap_or("-"),
    )?;
    session.close();
    session.wait_closed(LONG);
    match session.status() {
        Status::Failed(e) => Err(e.into()),
        _ => Ok(()),
    }
}

fn ctrl() -> Mods {
    Mods {
        ctrl: true,
        ..Mods::default()
    }
}

/// What to type in a shell to run this program there.
fn ourselves(kind: &ShellKind, arguments: &str) -> Result<String, Failure> {
    let program = std::env::current_exe()?;
    let call = match kind {
        ShellKind::PowerShell => "& ",
        _ => "",
    };
    Ok(format!("{call}\"{}\" {arguments}", program.display()))
}

/// Stretches of cells that look the same, for lines that have more than one look.
fn print_cells(out: &mut impl Write, screen: &Screen) -> Result<(), Failure> {
    for (number, row) in screen.rows().iter().enumerate() {
        let look = |cell: &bex_term::Cell| (cell.text, cell.background, cell.style);
        let stretches: Vec<_> = row.cells().chunk_by(|a, b| look(a) == look(b)).collect();
        if stretches.len() < 2 {
            continue;
        }
        writeln!(
            out,
            "row {number}{}",
            if row.wraps() { ", goes on" } else { "" }
        )?;
        let mut column = 0;
        for stretch in stretches {
            let text: String = stretch.iter().map(|cell| cell.char).collect();
            let (text, background) = (text.trim_end(), stretch[0].background);
            if !text.is_empty() || background != screen.background() {
                writeln!(
                    out,
                    "  {column:3} {:?} on {background:?} {:?} {text:?}",
                    stretch[0].text, stretch[0].style
                )?;
            }
            column += stretch.len();
        }
    }
    Ok(())
}
