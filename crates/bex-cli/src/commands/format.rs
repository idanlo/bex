//! `format`: sizes and dates as text.

use std::{hint::black_box, io::Write, time::Instant};

use bex_core::entry::Time;

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "format",
    usage: "",
    about: "Prints sample sizes, counts and dates in this person's format, and what each call costs.",
    run,
};

fn run(context: &mut Context, args: Args) -> Result<(), Failure> {
    args.done()?;
    let (out, format) = (&mut context.out, &context.services.format);
    writeln!(
        out,
        "{:>26} {:>26} {:>14} {:>26}",
        "bytes", "size", "column", "number"
    )?;
    let sizes = [
        0,
        1,
        512,
        1023,
        1024,
        1025,
        9_636,
        76_390,
        1_048_575,
        1_048_576,
        641_728_512,
        1_975_684_956,
    ];
    for bytes in sizes.into_iter().chain([5 << 40, 1 << 62, u64::MAX]) {
        writeln!(
            out,
            "{bytes:>26} {:>26} {:>14} {:>26}",
            format.size(bytes),
            format.size_in_kb(bytes),
            format.number(bytes)
        )?;
    }
    let now = Time::now();
    let times = [
        ("now", now),
        ("winter", Time::from_unix(1_768_475_045, 0)),
        ("summer", Time::from_unix(1_784_113_445, 0)),
        ("1970", Time::from_unix(0, 0)),
        ("1601", Time::from_filetime(1)),
        ("9999", Time::from_unix(253_402_214_400, 0)),
        ("largest", Time::from_filetime(i64::MAX)),
        ("unknown", Time::UNKNOWN),
    ];
    writeln!(out)?;
    for (name, time) in times {
        writeln!(
            out,
            "{name:>8} {:>22} | {:>12} | {:>10} | {}",
            format.date_time(time),
            format.date(time),
            format.time(time),
            time.filetime()
        )?;
    }
    const CALLS: u32 = 10_000;
    let mut measure = |name: &str, call: &dyn Fn() -> String| {
        let start = Instant::now();
        (0..CALLS).for_each(|_| _ = black_box(call()));
        writeln!(
            out,
            "{name}: {:.2} µs per call",
            ms(start.elapsed()) * 1000.0 / f64::from(CALLS)
        )
    };
    measure("\nsize", &|| format.size(1_975_684_956))?;
    measure("number", &|| format.number(1_975_684_956))?;
    measure("date and time", &|| format.date_time(now))?;
    Ok(())
}
