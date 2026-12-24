//! `drag`: a window for dragging files to and from other programs.

use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "drag",
    usage: "<folder to drop into> <file>… [--allow copy,move,link] [--plain] [--log FILE]",
    about: "Opens a window: drag the files out of its left half, drop others on its right half. They are really \n\
            copied and moved; shortcuts are only reported. --plain drags with Windows' own picture. Ctrl+C and \n\
            Ctrl+X put the files on the clipboard, and Esc takes them back. Windows only.",
    run,
};

#[cfg(windows)]
fn run(_: &mut Context, mut args: Args) -> Result<(), Failure> {
    use std::{fs::File, io::Write, sync::Mutex, time::Instant};

    use bex_core::{entry::Time, location::Location};
    use bex_platform::{DragItem, DragWindow, DropEffects};

    let picture = !args.flag("--plain");
    let log: Option<String> = args.option("--log")?;
    let allow: Option<String> = args.option("--allow")?;
    let allowed = match allow.as_deref() {
        None => DropEffects::all(),
        Some(list) => list.split(',').try_fold(DropEffects::empty(), |all, one| {
            let one = match one {
                "copy" => DropEffects::COPY,
                "move" => DropEffects::MOVE,
                "link" => DropEffects::LINK,
                _ => return Err(Failure::Usage(format!("can't allow {one}"))),
            };
            Ok(all | one)
        })?,
    };
    let mut paths = Vec::new();
    while let Some(place) = args.next_place()? {
        match place {
            Location::Local(path) => paths.push(path),
            other => return Err(Failure::Usage(format!("{other} is not a file"))),
        }
    }
    if paths.is_empty() {
        return Err(Failure::Usage("a folder is missing".into()));
    }
    let into = paths.remove(0);
    let files = paths.into_iter().map(|path| {
        let found = std::fs::metadata(path.to_path_buf())?;
        Ok(DragItem {
            path,
            is_folder: found.is_dir(),
            size: found.len(),
            modified: found.modified().map(Time::from).unwrap_or_default(),
        })
    });
    let files = files.collect::<std::io::Result<_>>()?;
    let file = log.map(File::create).transpose()?.map(Mutex::new);
    let start = Instant::now();
    let window = DragWindow {
        files,
        into,
        allowed,
        picture,
    };
    window.run(move |line| {
        let line = format!("{:8.3}  {line}", start.elapsed().as_secs_f64());
        println!("{line}");
        if let Some(mut file) = file.as_ref().and_then(|file| file.lock().ok()) {
            let _ = writeln!(file, "{line}");
        }
    })?;
    Ok(())
}

#[cfg(not(windows))]
fn run(_: &mut Context, _: Args) -> Result<(), Failure> {
    Err(bex_core::Error::unsupported().into())
}
