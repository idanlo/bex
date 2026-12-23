//! `stat`: everything known about one item.

use std::{io::Write, time::Instant};

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "stat",
    usage: "<place>",
    about: "Prints one item, the volume it is on, and what can be done there.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let place = args.place()?;
    args.done()?;
    let backend = context.backends.for_location(&place)?;
    let start = Instant::now();
    let entry = backend.stat(&place);
    let (took, start) = (start.elapsed(), Instant::now());
    let volume = backend.volume(&place);
    let (volume_took, start) = (start.elapsed(), Instant::now());
    let caps = backend.caps();
    let caps_took = start.elapsed();

    let (out, format) = (&mut context.out, &context.services.format);
    writeln!(out, "place     {place}")?;
    writeln!(out, "key       {}", place.to_key())?;
    if let Some(path) = place.local() {
        writeln!(out, "length    {} UTF-16 units", path.utf16_len())?;
    }
    writeln!(
        out,
        "volume    {}  ({:.3} ms)",
        volume.as_str(),
        ms(volume_took)
    )?;
    writeln!(out, "caps      {caps:?}  ({:.3} ms)", ms(caps_took))?;
    let entry = entry?;
    writeln!(out, "name      {}", entry.name.display())?;
    writeln!(out, "kind      {:?}", entry.kind)?;
    writeln!(
        out,
        "size      {} bytes = {}",
        format.number(entry.size),
        format.size(entry.size)
    )?;
    if let Some(allocated) = entry.allocated {
        writeln!(out, "on disk   {} bytes", format.number(allocated))?;
    }
    writeln!(
        out,
        "modified  {}  (FILETIME {})",
        format.date_time(entry.modified),
        entry.modified.filetime()
    )?;
    writeln!(
        out,
        "created   {}  (FILETIME {})",
        format.date_time(entry.created),
        entry.created.filetime()
    )?;
    writeln!(out, "attrs     {:?}", entry.attrs)?;
    writeln!(
        out,
        "id        {}",
        entry
            .id
            .map_or("-".into(), |id| format!("{:032x}", id.get()))
    )?;
    writeln!(out, "took      {:.3} ms", ms(took))?;
    Ok(())
}
