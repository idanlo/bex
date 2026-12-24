//! The bex-cli binary: every engine from the command line, for VM tests and benchmarks.
//!
//! To add a command, write a file in `commands/` with a `pub const COMMAND: Command` and put it in the list there.

mod args;
mod commands;

use std::{
    io::{self, BufWriter, Write},
    process::ExitCode,
};

use args::Args;
use bex_archive::Archives;
use bex_core::{
    backend::Backends,
    error::{Error, ErrorKind},
};
use bex_platform::{Services, register_disks};
use bex_s3::S3;
use bex_settings::{Connections, Store};
use commands::COMMANDS;

/// What a command gets to work with.
struct Context {
    services: Services,
    backends: Backends,
    archives: Archives,
    /// The saved S3 connections.
    s3: S3,
    connections: Store<Connections>,
    /// Buffered. Flushed when the command ends.
    out: BufWriter<io::Stdout>,
}

impl Context {
    /// Writes changed settings to the disk. Commands that change them call it.
    fn settle(&self) {
        self.connections.flush();
    }
}

/// A subcommand.
struct Command {
    name: &'static str,
    /// Arguments, for the help.
    usage: &'static str,
    /// What it does, in one line, and more if needed.
    about: &'static str,
    run: fn(&mut Context, Args) -> Result<(), Failure>,
}

/// Why a command stopped.
enum Failure {
    /// The arguments are wrong.
    Usage(String),
    /// It was tried and didn't work.
    Error(Error),
    /// The output can't be written.
    Output(io::Error),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Output(e)
    }
}

fn main() -> ExitCode {
    let code = run();
    bex_preview::pdf::end_process_after_use(code);
    ExitCode::from(code)
}

/// Runs the command that the arguments name and returns the exit code. Everything is closed when it returns.
fn run() -> u8 {
    bex_platform::process::init();
    let folder = bex_settings::DataFolder::open();
    bex_settings::logger::init(&folder);
    bex_settings::perf::init(bex_platform::process::age());

    let mut arguments = std::env::args_os().skip(1);
    let name = arguments.next().unwrap_or_default();
    let Some(command) = COMMANDS.iter().find(|command| name == command.name) else {
        return help(!matches!(
            name.to_str(),
            Some("" | "help" | "--help" | "-h" | "/?")
        ));
    };
    let backends = Backends::new();
    register_disks(&backends);
    let (services, connections) = (Services::new(), folder.store::<Connections>());
    let archives = Archives::new(services.places.clone());
    archives.register(&backends);
    let s3 = S3::new(connections.clone(), services.secrets.clone());
    s3.register(&backends);
    let out = BufWriter::with_capacity(64 * 1024, io::stdout());
    let mut context = Context {
        services,
        backends,
        archives,
        s3,
        connections,
        out,
    };
    let time = bex_settings::perf::span(command.name);
    let result =
        (command.run)(&mut context, Args::new(arguments)).and_then(|()| Ok(context.out.flush()?));
    time.end();
    bex_settings::logger::flush();
    match result {
        Ok(()) => 0,
        Err(Failure::Usage(problem)) => {
            eprintln!("{problem}\n\nbex-cli {} {}", command.name, command.usage);
            2
        }
        Err(Failure::Error(e)) => {
            let _ = context.out.flush();
            eprintln!("error: {e}");
            // Lets a script tell "not there" from everything else.
            if e.kind() == ErrorKind::NotFound {
                3
            } else {
                1
            }
        }
        Err(Failure::Output(e)) => {
            // Whoever reads had enough. That is no reason to complain.
            if e.kind() != io::ErrorKind::BrokenPipe {
                eprintln!("error: can't write the output: {e}");
            }
            1
        }
    }
}

fn help(unknown: bool) -> u8 {
    println!(
        "Runs Bex's engines from the command line. BEX_LOG=debug and BEX_PERF=1 write to the log.\n"
    );
    for command in COMMANDS {
        println!("bex-cli {} {}", command.name, command.usage);
        command
            .about
            .lines()
            .for_each(|line| println!("    {line}"));
    }
    if unknown { 2 } else { 0 }
}
