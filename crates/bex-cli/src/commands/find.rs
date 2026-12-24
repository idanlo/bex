//! `find`: search below a folder, as the search box does it.

use std::{
    io::Write,
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use bex_core::entry::Kind;
use bex_scan::{Found, Query, Search};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "find",
    usage: "<place> <text> [--hidden] [--below] [--limit N] [--stop-after N] [--time]",
    about: "Finds files and folders by name below a place, those near the top first. Every word must be in the name; \n\
            `*` and `?` work as usual. --hidden looks at hidden items too, --below leaves out what is directly in the \n\
            place, --stop-after ends the search after N results.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let hidden = args.flag("--hidden");
    let only_below = args.flag("--below");
    let limit = args.option("--limit")?.unwrap_or(usize::MAX);
    let stop_after = args.option("--stop-after")?.unwrap_or(usize::MAX);
    let time = args.flag("--time");
    let place = args.place()?;
    let text = args.word("the text to look for")?;
    args.done()?;

    let (tx, rx) = channel();
    let query = Query {
        text,
        show_hidden: hidden,
        show_protected: hidden,
        only_below,
    };
    let start = Instant::now();
    let search = Search::start(&context.backends, vec![place], query, move |found| {
        _ = tx.send((Instant::now(), found));
    });
    let mut hits = Vec::new();
    let mut first: Option<Duration> = None;
    let mut hundredth: Option<Duration> = None;
    let summary = loop {
        let Ok((when, found)) = rx.recv() else {
            break search.summary();
        };
        match found {
            Found::Hits(more) => {
                first.get_or_insert(when - start);
                hits.extend(more);
                if hits.len() >= 100 {
                    hundredth.get_or_insert(when - start);
                }
                if hits.len() >= stop_after {
                    search.stop();
                    break search.summary();
                }
            }
            Found::Done(summary) => break summary,
        }
    };
    let out = &mut context.out;
    for hit in hits.iter().take(limit) {
        let name = hit.entry.name.as_ref();
        let place = hit.folder.child(name, hit.entry.kind);
        let place = place.map_or_else(|| name.display().into_owned(), |place| place.to_string());
        let folder = if hit.entry.kind == Kind::File {
            ""
        } else {
            "\\"
        };
        writeln!(out, "{place}{folder}")?;
    }
    if hits.len() > limit {
        writeln!(out, "... and {} more", hits.len() - limit)?;
    }
    if time {
        let show = |t: Option<Duration>| t.map_or("-".into(), |t| format!("{:.1} ms", ms(t)));
        writeln!(
            out,
            "time: {:.1} ms, first result {}, 100 results {}\n      {} results in {} folders, {} not readable, {}",
            ms(summary.took),
            show(first),
            show(hundredth),
            summary.hits,
            summary.folders,
            summary.unreadable,
            memory(),
        )?;
    }
    match summary.error {
        Some(e) => Err(e.into()),
        None => Ok(()),
    }
}
