//! `thumb`: thumbnails as files, and how long they take.

use std::{io::Write, path::PathBuf, sync::mpsc::channel, time::Instant};

use bex_core::{entry::Kind, error::ErrorKind, job::Cancel};
use bex_platform::ThumbnailRequest;

use super::{
    icon::{answer, entries, local, save},
    memory, ms,
};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "thumb",
    usage: "<file or folder>... [--size 256] [--cached] [--at-once] [--cancel] [--to <folder>]",
    about: "Makes thumbnails of files, or of everything in a folder, one after the other. --cached takes only those Windows\n\
            has already. --at-once asks for all together, and --cancel takes that back at once. --to writes PNG files.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let size = args.option("--size")?.unwrap_or(256);
    let to = args.option::<PathBuf>("--to")?;
    let (cached_only, at_once) = (args.flag("--cached"), args.flag("--at-once"));
    let cancelled = args.flag("--cancel");
    let mut paths = Vec::new();
    while let Some(place) = args.next_place()? {
        let path = local(&place)?;
        let backend = context.backends.for_location(&place)?;
        if backend.stat(&place)?.kind == Kind::File {
            paths.push(path);
            continue;
        }
        let files = entries(context, &place)?;
        let files = files.iter().filter(|entry| entry.kind == Kind::File);
        paths.extend(files.filter_map(|entry| path.join(&entry.name)));
    }
    args.done()?;
    let (thumbnails, out) = (&context.services.thumbnails, &mut context.out);
    let request = |path: &bex_core::path::LocalPath, cancel: &Cancel| ThumbnailRequest {
        path: path.clone(),
        size,
        cached_only,
        cancel: cancel.clone(),
    };
    let start = Instant::now();
    if at_once {
        let (tx, rx) = channel();
        let cancel = Cancel::new();
        for path in &paths {
            let tx = tx.clone();
            let reply = Box::new(move |result| {
                let _ = tx.send(result);
            });
            thumbnails.thumbnail(request(path, &cancel), reply);
        }
        drop(tx);
        if cancelled {
            cancel.cancel();
        }
        let mut count = [0; 5];
        for result in rx {
            count[match result.map_err(|e: bex_core::Error| e.kind()) {
                Ok(_) => 0,
                Err(ErrorKind::NotFound) => 1,
                Err(ErrorKind::Unsupported) => 2,
                Err(ErrorKind::Cancelled) => 3,
                Err(_) => 4,
            }] += 1;
        }
        let [good, missing, unsupported, cancelled, failed] = count;
        writeln!(
            out,
            "{good} thumbnails in {:.0} ms. Not in the cache {missing}, none for the type {unsupported}, \
             cancelled {cancelled}, failed {failed}",
            ms(start.elapsed())
        )?;
        writeln!(out, "{}", memory())?;
        return Ok(());
    }
    let mut times = Vec::new();
    for path in &paths {
        let name = path.name_or_root().display().into_owned();
        let (result, took) =
            answer(|reply| thumbnails.thumbnail(request(path, &Cancel::new()), reply));
        match result {
            Ok(image) => {
                let (width, height) = (image.width, image.height);
                writeln!(out, "{:9.3} ms  {width:4} x {height:<4}  {name}", ms(took))?;
                times.push(took);
                if let Some(folder) = &to {
                    save(&folder.join(format!("{name}-{size}.png")), &image)?;
                }
            }
            Err(e) => writeln!(out, "{:9.3} ms  {name}: {e}", ms(took))?,
        }
    }
    times.sort();
    if let Some(middle) = times.get(times.len() / 2) {
        writeln!(
            out,
            "{} thumbnails, median {:.2} ms, all {:.0} ms, {}",
            times.len(),
            ms(*middle),
            ms(start.elapsed()),
            memory()
        )?;
    }
    Ok(())
}
