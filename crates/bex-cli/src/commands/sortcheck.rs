//! `sortcheck`: whether our order of names is Explorer's.

use std::{cmp::Ordering, io::Write, ops::ControlFlow, time::Instant};

use bex_core::{
    job::Cancel,
    name::{Name, NameRef},
    sort::{NaturalKeyer, SortKeyer},
};
use bex_platform::compare_like_explorer;

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "sortcheck",
    usage: "<folder> | --ascii  [--show N]",
    about: "Sorts the names in a folder three ways: by the system's sort keys, by StrCmpLogicalW as Explorer does, and\n\
            by our own keys for other systems. Prints where they differ. --ascii sorts names made of each printable\n\
            character instead. Fails if the system's keys and Explorer disagree.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let show = args.option("--show")?.unwrap_or(20usize);
    let names = if args.flag("--ascii") {
        (' '..='~')
            .flat_map(|c| {
                [
                    format!("{c}"),
                    format!("a{c}"),
                    format!("a{c}b"),
                    format!("{c}1"),
                ]
            })
            .map(|n| n.as_str().into())
            .collect()
    } else {
        let place = args.place()?;
        let mut names: Vec<Name> = Vec::new();
        context
            .backends
            .for_location(&place)?
            .list(&place, &Cancel::new(), &mut |batch| {
                names.extend(batch.into_iter().map(|entry| entry.name));
                ControlFlow::Continue(())
            })?;
        names
    };
    args.done()?;
    let out = &mut context.out;
    writeln!(out, "{} names", names.len())?;

    let system = by_key(&names, &*context.services.sort_keyer);
    let natural = by_key(&names, &NaturalKeyer);
    writeln!(
        out,
        "system keys: {:.2} ms, {:.0} bytes per name",
        system.ms, system.bytes
    )?;
    writeln!(
        out,
        "own keys:    {:.2} ms, {:.0} bytes per name",
        natural.ms, natural.bytes
    )?;
    if compare_like_explorer(NameRef::new("a"), NameRef::new("b")).is_none() {
        writeln!(out, "StrCmpLogicalW: not on this system")?;
        return Ok(());
    }
    let start = Instant::now();
    let mut explorer: Vec<&Name> = names.iter().collect();
    // Raw names settle ties, as in the directory model.
    let compare = |a: &&Name, b: &&Name| like_explorer(a, b).then_with(|| a.cmp(b));
    explorer.sort_by(compare);
    writeln!(out, "StrCmpLogicalW: {:.2} ms", ms(start.elapsed()))?;

    let system_wrong = differences(out, "system keys", &system.order, &explorer, show)?;
    differences(out, "own keys", &natural.order, &explorer, show)?;
    if system_wrong > 0 {
        return Err(bex_core::Error::other(
            "the system's sort keys give another order than Explorer",
        )
        .into());
    }
    Ok(())
}

fn like_explorer(a: &Name, b: &Name) -> Ordering {
    compare_like_explorer(a.as_ref(), b.as_ref()).unwrap_or(Ordering::Equal)
}

struct Sorted<'a> {
    order: Vec<&'a Name>,
    ms: f64,
    bytes: f64,
}

fn by_key<'a>(names: &'a [Name], keyer: &dyn SortKeyer) -> Sorted<'a> {
    let start = Instant::now();
    let key = |name: &'a Name| {
        let mut key = Vec::with_capacity(64);
        keyer.push_key(name.as_ref(), &mut key);
        (key, name)
    };
    let mut keyed: Vec<_> = names.iter().map(key).collect();
    keyed.sort();
    let ms = ms(start.elapsed());
    let bytes =
        keyed.iter().map(|(key, _)| key.len()).sum::<usize>() as f64 / names.len().max(1) as f64;
    Sorted {
        order: keyed.into_iter().map(|(_, name)| name).collect(),
        ms,
        bytes,
    }
}

/// Neighbours in our order that Explorer would swap. Counting positions instead would count every name after the first
/// one out of place.
fn differences(
    out: &mut impl Write,
    what: &str,
    ours: &[&Name],
    explorer: &[&Name],
    show: usize,
) -> std::io::Result<usize> {
    let places = ours.iter().zip(explorer).filter(|(a, b)| a != b).count();
    let swapped: Vec<_> = ours
        .windows(2)
        .filter(|w| like_explorer(w[0], w[1]) == Ordering::Greater)
        .collect();
    if places == 0 && swapped.is_empty() {
        writeln!(out, "{what}: same order as StrCmpLogicalW")?;
        return Ok(0);
    }
    writeln!(
        out,
        "{what}: {places} names in another place, {} neighbours swapped",
        swapped.len()
    )?;
    for pair in swapped.iter().take(show) {
        writeln!(
            out,
            "    we say {:?} < {:?}",
            pair[0].display(),
            pair[1].display()
        )?;
    }
    if show > 0 && explorer.len() <= 400 {
        let list = explorer
            .iter()
            .map(|name| name.display().into_owned())
            .collect::<Vec<_>>();
        writeln!(out, "    StrCmpLogicalW's order: {list:?}")?;
    }
    Ok(places.max(swapped.len()))
}
