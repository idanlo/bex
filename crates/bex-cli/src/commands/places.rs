//! `places`: known folders and drives.

use std::{io::Write, time::Instant};

use bex_platform::KnownFolder;

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "places",
    usage: "",
    about: "Prints the known folders and all drives, with label, file system and space.",
    run,
};

fn run(context: &mut Context, args: Args) -> Result<(), Failure> {
    args.done()?;
    let (out, places, format) = (
        &mut context.out,
        &context.services.places,
        &context.services.format,
    );
    let start = Instant::now();
    let folders = KnownFolder::ALL.map(|which| (which, places.known_folder(which)));
    writeln!(out, "Known folders ({:.3} ms)", ms(start.elapsed()))?;
    for (which, path) in folders {
        let path = path.map_or("-".into(), |path| path.to_string());
        writeln!(out, "  {:16} {path}", format!("{which:?}"))?;
    }
    let start = Instant::now();
    let drives = places.drives();
    writeln!(out, "Drives ({:.3} ms)", ms(start.elapsed()))?;
    for drive in drives {
        let start = Instant::now();
        let info = places.volume_info(&drive.root);
        let took = ms(start.elapsed());
        write!(
            out,
            "  {:32} {:?}",
            drive.display_name(info.as_ref().ok()),
            drive.kind
        )?;
        if let Some(remote) = &drive.remote {
            write!(out, " {remote}")?;
        }
        match info {
            Ok(info) => {
                let only = if info.read_only { ", read-only" } else { "" };
                let (free, total) = (format.size(info.free), format.size(info.total));
                writeln!(
                    out,
                    ", {}, {free} free of {total}{only} ({took:.3} ms)",
                    info.file_system
                )?;
            }
            Err(e) => writeln!(out, ", {e} [{:?}] ({took:.3} ms)", e.kind())?,
        }
    }
    Ok(())
}
