//! `watch`: what other programs do to a folder, through the directory model as the window uses it.

use std::{
    collections::BTreeSet,
    io::Write,
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use bex_core::{
    dir::{DirEngine, LoadState, Notice, Sort, SortBy, ViewOptions},
    location::Location,
    name::Name,
};
use bex_platform::{WatchEvent, process};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "watch",
    usage: "<folder> [--seconds N] [--check N] [--quiet]",
    about: "Prints what happens in a folder. At the end it reads the folder and compares it with what the watching \n\
            and the directory model made of it. --check asks the folder for its date every N seconds, as the \n\
            window does when it is activated: some drives tell nothing by themselves. --quiet prints only the summary.",
    run,
};

/// What is worth counting.
#[derive(Default)]
struct Seen {
    batches: u32,
    added: u32,
    removed: u32,
    renamed: u32,
    modified: u32,
    rescans: u32,
    largest: usize,
    shortest: Option<Duration>,
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let seconds = args.option("--seconds")?.unwrap_or(30.0);
    let check = args.option("--check")?.map(Duration::from_secs_f64);
    let quiet = args.flag("--quiet");
    let place = args.place()?;
    args.done()?;
    let Location::Local(folder) = &place else {
        return Err(Failure::Usage(format!("{place} is not a folder on a disk")));
    };
    let view = || ViewOptions {
        sort: Sort::new(SortBy::Name),
        group: None,
        filter: Default::default(),
        show_hidden: true,
        show_protected: true,
    };
    let engine = DirEngine::new(
        context.backends.clone(),
        context.services.sort_keyer.clone(),
    );

    let (tx, rx) = channel();
    let start = Instant::now();
    let sender = tx.clone();
    let registration = context.services.watcher.watch(
        folder,
        Box::new(move |event| _ = sender.send((Instant::now(), event))),
    )?;
    let registered = start.elapsed();
    let dir = engine.open(place.clone(), view(), || {});
    let before = process::cpu_time();
    writeln!(
        context.out,
        "watching {place} ({:.3} ms to register)",
        ms(registered)
    )?;
    context.out.flush()?;

    let end = start + Duration::from_secs_f64(seconds);
    let (mut seen, mut last, mut gone) = (Seen::default(), None, false);
    let mut next_check = check.map(|every| start + every);
    loop {
        let until = next_check.map_or(end, |next| next.min(end));
        let Ok((when, event)) = rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        else {
            if Instant::now() >= end {
                break;
            }
            context.services.watcher.check();
            next_check = check.map(|every| Instant::now() + every);
            continue;
        };
        let at = when.duration_since(start).as_secs_f64();
        match event {
            WatchEvent::Changed(notices) => {
                if !quiet {
                    print(&mut context.out, at, &notices)?;
                }
                seen.count(&notices);
                if let Some(last) = last.replace(when) {
                    let pause = when.duration_since(last);
                    seen.shortest = Some(seen.shortest.map_or(pause, |s| s.min(pause)));
                }
                dir.notice(notices);
            }
            WatchEvent::Gone => {
                writeln!(context.out, "{at:7.3} s  gone")?;
                gone = true;
                break;
            }
        }
        context.out.flush()?;
    }
    let cpu = process::cpu_time()
        .zip(before)
        .map(|(now, then)| now - then);
    let stop = Instant::now();
    drop(registration);
    let stopped = stop.elapsed();
    writeln!(
        context.out,
        "{} reports: {} added, {} removed, {} renamed, {} modified, {} times \"read it again\"; largest {}, shortest \
         pause {:.0} ms",
        seen.batches,
        seen.added,
        seen.removed,
        seen.renamed,
        seen.modified,
        seen.rescans,
        seen.largest,
        ms(seen.shortest.unwrap_or_default())
    )?;
    writeln!(
        context.out,
        "{:.1} ms of CPU, {}, {:.3} ms to stop",
        ms(cpu.unwrap_or_default()),
        memory(),
        ms(stopped)
    )?;
    if gone {
        return Ok(());
    }

    // The model may still be reading. Then compare it with the folder as it really is.
    let names = |dir: &bex_core::dir::Dir| -> BTreeSet<Name> {
        let snapshot = dir.snapshot();
        let rows = snapshot.rows(0..snapshot.len());
        rows.map(|item| item.name.to_name()).collect()
    };
    let (tx, rx) = channel();
    let truth = engine.open(place, view(), move || _ = tx.send(()));
    while matches!(truth.snapshot().state(), LoadState::Loading) {
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }
    let truth = names(&truth);
    let waiting = Instant::now();
    let mut model = names(&dir);
    while model != truth && waiting.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
        model = names(&dir);
    }
    let (missed, extra) = (
        truth.difference(&model).count(),
        model.difference(&truth).count(),
    );
    writeln!(
        context.out,
        "{} items; the model has {}: {missed} missed, {extra} that aren't there",
        truth.len(),
        model.len()
    )?;
    Ok(())
}

impl Seen {
    fn count(&mut self, notices: &[Notice]) {
        self.batches += 1;
        self.largest = self.largest.max(notices.len());
        for notice in notices {
            *match notice {
                Notice::Added(_) => &mut self.added,
                Notice::Removed(_) => &mut self.removed,
                Notice::Renamed { .. } => &mut self.renamed,
                Notice::Modified(_) => &mut self.modified,
                Notice::Rescan => &mut self.rescans,
            } += 1;
        }
    }
}

fn print(out: &mut impl Write, at: f64, notices: &[Notice]) -> std::io::Result<()> {
    write!(out, "{at:7.3} s ")?;
    for notice in notices.iter().take(8) {
        match notice {
            Notice::Added(name) => write!(out, " +{}", name.display())?,
            Notice::Removed(name) => write!(out, " -{}", name.display())?,
            Notice::Modified(name) => write!(out, " ~{}", name.display())?,
            Notice::Renamed { from, to } => {
                write!(out, " {} > {}", from.display(), to.display())?;
            }
            Notice::Rescan => write!(out, " read it again")?,
        }
    }
    if notices.len() > 8 {
        write!(out, " … {} altogether", notices.len())?;
    }
    writeln!(out)
}
