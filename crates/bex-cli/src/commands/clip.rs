//! `clip`: files and text on the clipboard, in both directions with other programs.

use std::{io::Write, sync::mpsc::channel, time::Instant};

use bex_core::{error::Result, location::Location, path::LocalPath};
use bex_platform::{Clipboard, FileIntent, FilesOnClipboard, Owner, Reply, paths_as_text};

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "clip",
    usage: "get | set-copy <file>… | set-cut <file>… | copy-as-path <file>… | set-text <text> | moved",
    about: "Reads the clipboard, or puts files or text on it for other programs to paste. moved takes files that \n\
            were cut off the clipboard, as Bex does after it has moved them. No file is touched.",
    run,
};

fn files(args: &mut Args) -> Result<Vec<LocalPath>, Failure> {
    let mut paths = Vec::new();
    while let Some(place) = args.next_place()? {
        match place {
            Location::Local(path) => paths.push(path),
            other => return Err(Failure::Usage(format!("{other} is not a file"))),
        }
    }
    if paths.is_empty() {
        return Err(Failure::Usage("no files".into()));
    }
    Ok(paths)
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Reply<T>)) -> Result<T> {
    let (tx, rx) = channel();
    ask(Box::new(move |answer| _ = tx.send(answer)));
    rx.recv()
        .unwrap_or_else(|_| Err(bex_core::Error::other("the service went away")))
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let (out, clipboard) = (&mut context.out, &*context.services.clipboard);
    let what = args.word("what to do")?;
    let start = Instant::now();
    match &*what {
        "get" => {
            args.done()?;
            get(out, clipboard)?;
        }
        "set-copy" | "set-cut" => {
            let intent = if what == "set-cut" {
                FileIntent::Cut
            } else {
                FileIntent::Copy
            };
            let paths = files(&mut args)?;
            let files = FilesOnClipboard { paths, intent };
            let start = Instant::now();
            clipboard.set_files(Owner::NONE, &files)?;
            writeln!(
                out,
                "{:?} {} files ({:.3} ms)",
                intent,
                files.paths.len(),
                ms(start.elapsed())
            )?;
        }
        "copy-as-path" => {
            let paths = files(&mut args)?;
            clipboard.set_text(Owner::NONE, &paths_as_text(&paths))?;
            writeln!(out, "{} paths as text", paths.len())?;
        }
        "set-text" => {
            let text = args.word("the text")?;
            args.done()?;
            clipboard.set_text(Owner::NONE, &text)?;
            writeln!(out, "text ({:.3} ms)", ms(start.elapsed()))?;
        }
        "moved" => {
            args.done()?;
            match wait(|reply| clipboard.files(reply))? {
                Some(files) => {
                    let count = files.paths.len();
                    let start = Instant::now();
                    wait(|reply| clipboard.files_were_moved(files, reply))?;
                    let took = ms(start.elapsed());
                    let left = if clipboard.has_files() {
                        "still"
                    } else {
                        "no longer"
                    };
                    writeln!(out, "{count} files, {left} on the clipboard ({took:.3} ms)")?;
                }
                None => writeln!(out, "no files on the clipboard")?,
            }
        }
        other => return Err(Failure::Usage(format!("can't {other}"))),
    }
    Ok(())
}

fn get(out: &mut impl Write, clipboard: &dyn Clipboard) -> Result<(), Failure> {
    let start = Instant::now();
    let (has_files, has_text) = (clipboard.has_files(), clipboard.has_text());
    let asked = ms(start.elapsed());
    writeln!(
        out,
        "has files {has_files}, has text {has_text} ({asked:.3} ms)"
    )?;
    let start = Instant::now();
    let files = wait(|reply| clipboard.files(reply))?;
    let took = ms(start.elapsed());
    if let Some(files) = files {
        let count = files.paths.len();
        writeln!(out, "{:?} {count} files ({took:.3} ms)", files.intent)?;
        for path in files.paths.iter().take(20) {
            writeln!(out, "  {path}")?;
        }
        if count > 20 {
            writeln!(out, "  … and {} more", count - 20)?;
        }
    }
    if let Some(text) = wait(|reply| clipboard.text(reply))? {
        writeln!(out, "text: {text:?}")?;
    }
    Ok(())
}
