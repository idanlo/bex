//! `list`: a folder, through the directory model as the window uses it.

use std::{
    io::Write,
    sync::{Arc, mpsc::channel},
    time::{Duration, Instant},
};

use bex_core::{
    dir::{DirEngine, LoadState, Snapshot, Sort, SortBy, Timing, ViewOptions},
    entry::{Attrs, Kind},
    location::Location,
};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "list",
    usage: "<place> [--sort name|modified|created|size|type|arrival|class] [--desc] [--limit N] [--filter TEXT] \
            [--visible] [--time] [--repeat N]",
    about: "Lists a folder in order. --visible leaves out hidden items. --time prints how long it took and how much \n\
            memory; --repeat does it again and prints each.",
    run,
};

/// Times of one listing, from the call that opens the folder.
struct Run {
    /// Until rows were ready to be drawn.
    first_rows: Option<Duration>,
    /// How many there were.
    first_count: usize,
    /// Until all of them were, in order.
    complete: Duration,
    timing: Timing,
    snapshots: u64,
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let by = match args.option::<String>("--sort")?.as_deref() {
        None | Some("name") => SortBy::Name,
        Some("modified") => SortBy::Modified,
        Some("created") => SortBy::Created,
        Some("size") => SortBy::Size,
        Some("type") => SortBy::Type,
        Some("arrival") => SortBy::Arrival,
        Some("class") => SortBy::StorageClass,
        Some(other) => return Err(Failure::Usage(format!("can't sort by {other}"))),
    };
    let mut sort = Sort::new(by);
    sort.descending |= args.flag("--desc");
    let hidden = !args.flag("--visible");
    let filter = args.option("--filter")?.unwrap_or_default();
    let view = ViewOptions {
        sort,
        group: None,
        filter,
        show_hidden: hidden,
        show_protected: hidden,
    };
    let limit = args.option("--limit")?.unwrap_or(usize::MAX);
    let time = args.flag("--time");
    let repeat = args.option("--repeat")?.unwrap_or(1usize).max(1);
    let place = args.place()?;
    args.done()?;

    let mut last = None;
    for _ in 0..repeat {
        drop(last.take()); // so that memory is that of one listing
        let (snapshot, run) = open(context, &place, &view);
        if time {
            report(context, &snapshot, &run)?;
        }
        last = Some(snapshot);
    }
    let Some(snapshot) = last else { return Ok(()) };
    for item in snapshot.rows(0..limit.min(snapshot.len())) {
        let size = item
            .size
            .filter(|_| item.kind == Kind::File)
            .map(|size| context.services.format.number(size));
        writeln!(
            context.out,
            "{} {:>20} {:>16}  {}",
            letters(item.kind, item.attrs),
            context.services.format.date_time(item.modified),
            size.unwrap_or_default(),
            item.name.display(),
        )?;
    }
    if snapshot.len() > limit {
        writeln!(context.out, "... and {} more", snapshot.len() - limit)?;
    }
    match snapshot.state() {
        LoadState::Failed(e) => Err(e.clone().into()),
        LoadState::Partial => Ok(writeln!(
            context.out,
            "... and more: this place is loaded in parts"
        )?),
        _ => Ok(()),
    }
}

/// Opens the folder and waits until it is listed.
fn open(context: &Context, place: &Location, view: &ViewOptions) -> (Arc<Snapshot>, Run) {
    let (wake, woken) = channel();
    let engine = DirEngine::new(
        context.backends.clone(),
        context.services.sort_keyer.clone(),
    );
    let start = Instant::now();
    let dir = engine.open(place.clone(), view.clone(), move || {
        _ = wake.send(Instant::now())
    });
    let (mut first_rows, mut first_count) = (None, 0);
    loop {
        let when = woken.recv().unwrap_or_else(|_| Instant::now());
        let snapshot = dir.snapshot();
        if first_rows.is_none() && !snapshot.is_empty() {
            (first_rows, first_count) = (Some(when - start), snapshot.len());
        }
        if !matches!(snapshot.state(), LoadState::Loading) {
            let (timing, snapshots) = (snapshot.timing(), snapshot.sequence());
            return (
                snapshot,
                Run {
                    first_rows,
                    first_count,
                    complete: when - start,
                    timing,
                    snapshots,
                },
            );
        }
    }
}

fn report(context: &mut Context, snapshot: &Snapshot, run: &Run) -> std::io::Result<()> {
    let out = &mut context.out;
    let show = |time: Option<Duration>| time.map_or("-".into(), |time| format!("{:.2}", ms(time)));
    writeln!(
        out,
        "time: first batch {} ms, first {} rows ready {} ms, listed {} ms, sorted and complete {:.2} ms, \
         sorting {:.2} ms, {} snapshots",
        show(run.timing.first_batch),
        run.first_count,
        show(run.first_rows),
        show(run.timing.listed),
        ms(run.complete),
        ms(run.timing.sorting),
        run.snapshots,
    )?;
    writeln!(
        out,
        "      {} entries, {} shown, {} hidden, {}",
        snapshot.total(),
        snapshot.len(),
        snapshot.hidden(),
        memory()
    )
}

/// What an item is, as in `dir` and `attrib`: directory, read-only, hidden, system, then link, junction, cloud, app.
fn letters(kind: Kind, attrs: Attrs) -> String {
    let first = match kind {
        Kind::File => '-',
        Kind::Folder => 'd',
        Kind::Drive => 'D',
        Kind::Share => 'S',
        Kind::Bucket => 'B',
    };
    let others = [
        (Attrs::READ_ONLY, 'r'),
        (Attrs::HIDDEN, 'h'),
        (Attrs::SYSTEM, 's'),
        (Attrs::LINK, 'l'),
        (Attrs::JUNCTION, 'j'),
        (Attrs::CLOUD, 'c'),
        (Attrs::APP_ALIAS, 'x'),
        (Attrs::DEHYDRATED, 'o'),
    ];
    let others = others
        .into_iter()
        .map(|(flag, letter)| if attrs.contains(flag) { letter } else { '-' });
    std::iter::once(first).chain(others).collect()
}
