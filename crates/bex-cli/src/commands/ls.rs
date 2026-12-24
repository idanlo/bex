//! `ls`: what is in an archive, through the backend that shows it as a folder.

use std::{io::Write, ops::ControlFlow, time::Instant};

use bex_core::{
    entry::{Entry, Kind},
    job::Cancel,
    location::Location,
};

use super::{extract, memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "ls",
    usage: "<archive>[\\<folder inside>] [-r] [--limit N] [--encoding CODEPAGE] [--password TEXT] [--time]",
    about: "Lists a folder of an archive without extracting it, with -r also the folders below. --time opens and lists\n\
            it, then lists it again, and prints how long both took.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let deep = args.flag("-r");
    let time = args.flag("--time");
    let limit = args.option("--limit")?.unwrap_or(usize::MAX);
    let encoding = extract::encoding(&mut args)?;
    let password = extract::password(&mut args)?;
    let place = args.place()?;
    args.done()?;
    // What was typed can be the archive itself, also one in another archive.
    let is_folder = matches!(&place, Location::Archive { inner, .. } if {
        inner.is_empty() || context.backends.for_location(&place)?.stat(&place)?.kind == Kind::Folder
    });
    let place = if is_folder {
        place
    } else {
        place.enter_archive()
    };
    let Location::Archive { file, .. } = &place else {
        return Err(Failure::Usage(format!("{place} is not an archive")));
    };
    let (archives, backends) = (&context.archives, &context.backends);
    if encoding.is_some() {
        archives.set_encoding(backends, file, encoding)?;
    }
    if password.is_some() {
        archives.set_password(backends, file, password)?;
    }

    let backend = backends.for_location(&place)?;
    let out = &mut context.out;
    if time {
        for what in ["opened and listed", "listed again"] {
            let (start, mut first, mut count) = (Instant::now(), None, 0);
            backend.list(&place, &Cancel::new(), &mut |batch| {
                first.get_or_insert_with(|| start.elapsed());
                count += batch.len();
                ControlFlow::Continue(())
            })?;
            writeln!(
                out,
                "time: {what} in {:.2} ms, the first of {count} items after {:.2} ms, {}",
                ms(start.elapsed()),
                ms(first.unwrap_or_default()),
                memory(),
            )?;
        }
    }

    let mut left = limit;
    let mut folders = vec![place.clone()];
    while let Some(folder) = folders.pop() {
        let mut entries: Vec<Entry> = Vec::new();
        backend.list(&folder, &Cancel::new(), &mut |batch| {
            entries.extend(batch);
            ControlFlow::Continue(())
        })?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        if deep {
            let below = entries.iter().rev().filter(|e| e.kind == Kind::Folder);
            folders.extend(below.filter_map(|e| folder.child(&e.name, e.kind)));
        }
        let Location::Archive { inner, .. } = &folder else {
            continue;
        };
        let above = if inner.is_empty() { "" } else { "/" };
        for entry in entries.iter().take(left) {
            writeln!(
                out,
                "{} {:>20} {:>16}  {inner}{above}{}",
                if entry.kind == Kind::Folder { 'd' } else { '-' },
                context.services.format.date_time(entry.modified),
                context.services.format.number(entry.size),
                entry.name.display(),
            )?;
        }
        left -= left.min(entries.len());
        if left == 0 {
            break;
        }
    }

    if let Some(info) = archives.info(file) {
        writeln!(
            out,
            "{:?}: {} files, {} folders, {} bytes{}{}",
            info.format,
            info.files,
            info.folders,
            info.bytes,
            if info.encrypted { ", encrypted" } else { "" },
            if info.incomplete {
                ", list is damaged"
            } else {
                ""
            },
        )?;
        if let Some(encoding) = info.encoding {
            writeln!(out, "names read as code page {}", encoding.code_page())?;
        }
        extract::problems(out, &info.problems, 0)?;
    }
    Ok(())
}
