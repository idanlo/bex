//! `zip`: files and folders into a new zip.

use std::{io::Write, time::Instant};

use bex_archive::CreateOptions;
use bex_core::location::Location;

use super::{
    extract::{Watch, problems},
    memory, ms,
};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "zip",
    usage: "<new zip> <file or folder>... [--level 1-9] [--threads N] [--time] [--progress] [--cancel-at PERCENT]",
    about: "Packs files and folders into a new zip. A name that is taken gets a number.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let options = CreateOptions {
        level: args
            .option("--level")?
            .unwrap_or(CreateOptions::default().level),
        threads: args.option("--threads")?,
    };
    let time = args.flag("--time");
    let watch = Watch {
        progress: args.flag("--progress"),
        pause: None,
        cancel: args.option("--cancel-at")?,
    };
    let Location::Local(target) = args.place()?.without_archives() else {
        return Err(Failure::Usage("can only write to a disk".into()));
    };
    let mut items = vec![args.place()?];
    while let Some(item) = args.next_place()? {
        items.push(item);
    }
    args.done()?;

    let start = Instant::now();
    let done = watch.over(|ctl| {
        let archives = &context.archives;
        archives.create_zip(&context.backends, &items, &target, &options, ctl)
    });
    let took = start.elapsed();
    let out = &mut context.out;
    if time {
        writeln!(out, "time: {:.0} ms, {}", ms(took), memory())?;
    }
    let done = done?;
    writeln!(
        out,
        "{}: {} files, {} folders, {} bytes in {}",
        done.file, done.files, done.folders, done.bytes, done.packed
    )?;
    problems(out, &done.problems, done.more_problems)?;
    Ok(())
}
