//! `preview-hold`: an arrow key held down with the preview pane open, through the real pipeline.

use std::{
    io::Write,
    sync::mpsc::{RecvTimeoutError, channel},
    time::{Duration, Instant},
};

use bex_core::{Entry, job::Cancel};
use bex_preview::{
    Bitmap,
    pipeline::{Env, Item, Preview, Session, State, nearby},
};

use super::{memory, ms, preview::size};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "preview-hold",
    usage: "<folder> [--every MS] [--count N] [--px N|WxH] [--idle]",
    about: "Goes through the files of a folder as a held arrow key does, 33 ms for each, and counts what the preview\n\
            pipeline did for it. --every 1000 is a person looking at each. --idle then stays on the last\n\
            file until the cache has shrunk and the threads have ended.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let every = Duration::from_millis(args.option("--every")?.unwrap_or(33));
    let count = args.option("--count")?.unwrap_or(400usize);
    let px = args.option::<String>("--px")?;
    let px = size(px.as_deref().unwrap_or("1000"))?;
    let idle = args.flag("--idle");
    let folder = args.place()?;
    args.done()?;
    let backend = context.backends.for_location(&folder)?;
    let mut entries: Vec<Entry> = Vec::new();
    backend.list(&folder, &Cancel::new(), &mut |batch| {
        entries.extend(batch);
        std::ops::ControlFlow::Continue(())
    })?;
    entries.retain(|entry| !entry.kind.is_container());
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    if entries.is_empty() {
        return Err(Failure::Usage("there are no files in it".into()));
    }
    let item = |at: usize| {
        let entry = entries[at % entries.len()].clone();
        let location = folder.child(entry.name.as_ref(), entry.kind)?;
        Some(Item { location, entry })
    };

    let (wake, woken) = channel();
    let notify = move || {
        let _ = wake.send(());
    };
    let mut env = Env::new(context.backends.clone());
    env.thumbnails = Some(context.services.thumbnails.clone());
    let mut session: Session<std::sync::Arc<Bitmap>> =
        Session::new(env, notify, std::sync::Arc::new);
    session.set_size(px, true);

    // What a window would see, and how long its thread was busy with it.
    let (mut own, mut blank, mut oldest) = (0, 0, Duration::ZERO);
    let (mut shows, mut polls) = (Vec::with_capacity(count), Vec::new());
    let mut ready = Vec::new();
    let mut worst = Slowest::default();
    let start = Instant::now();
    let mut shown = start;
    let mut was_ready = false;
    let mut look = |session: &Session<_>, shown: Instant, was_ready: &mut bool| {
        if session.view().state == State::Ready && !*was_ready {
            *was_ready = true;
            ready.push(shown.elapsed());
        }
    };
    for at in 0..count {
        let near = nearby(at, at.checked_sub(1), count)
            .filter_map(item)
            .collect();
        let Some(next) = item(at) else { continue };
        let due = start + every * at as u32;
        loop {
            let left = due.saturating_duration_since(Instant::now());
            match woken.recv_timeout(left) {
                Ok(()) => {
                    polls.push(worst.poll(at, &mut session, px));
                    look(&session, shown, &mut was_ready);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if at > 0 {
            let view = session.view();
            oldest = oldest.max(view.outdated.unwrap_or_default());
            match view.state {
                State::Loading | State::Ready => own += 1,
                State::Waiting | State::Slow => blank += 1,
                _ => {}
            }
        }
        shown = Instant::now();
        was_ready = false;
        session.show(next, near);
        shows.push(shown.elapsed());
        look(&session, shown, &mut was_ready);
    }
    // The key is let go.
    while !was_ready && shown.elapsed() < Duration::from_secs(30) {
        if woken.recv_timeout(Duration::from_millis(100)).is_ok() {
            polls.push(worst.poll(count, &mut session, px));
        }
        look(&session, shown, &mut was_ready);
    }
    let stop = shown.elapsed();
    while !session.is_settled() && shown.elapsed() < Duration::from_secs(30) {
        let _ = woken.recv_timeout(Duration::from_millis(100));
        session.poll();
    }

    let out = &mut context.out;
    let counters = session.counters();
    writeln!(
        out,
        "{count} items, one every {} ms, for {px:?} pixels",
        ms(every)
    )?;
    writeln!(
        out,
        "the last was complete {:.1} ms after it was selected",
        ms(stop)
    )?;
    writeln!(
        out,
        "before the next one came, {own} showed something of their own and {blank} nothing; the others showed an \
         earlier one, left up to {:.0} ms before",
        ms(oldest)
    )?;
    ready.sort();
    if let (Some(half), Some(most)) = (ready.get(ready.len() / 2), ready.last()) {
        let (half, most) = (ms(*half), ms(*most));
        writeln!(
            out,
            "{} were complete: half within {half:.1} ms, all within {most:.1} ms",
            ready.len()
        )?;
    }
    for (name, mut took) in [("show", shows), ("poll", polls)] {
        took.sort();
        let part = |of: usize| ms(took.get(took.len() * of / 100).copied().unwrap_or_default());
        writeln!(
            out,
            "main thread, {} calls of {name}: {:.1} ms in all, half within {:.3} ms, 99 of 100 within {:.2} ms, \
             longest {:.2} ms",
            took.len(),
            ms(took.iter().sum()),
            part(50),
            part(99),
            took.last().map_or(0.0, |t| ms(*t))
        )?;
    }
    writeln!(
        out,
        "longest poll: at item {}, {:.2} ms taking in, {:.2} ms freeing pictures, {:.2} ms asking for what is visible",
        worst.at,
        ms(worst.parts[0]),
        ms(worst.parts[1]),
        ms(worst.parts[2])
    )?;
    writeln!(out, "{counters:#?}")?;
    writeln!(out, "stored: {} bytes", session.stored_bytes())?;
    writeln!(out, "memory: {}, {}", memory(), private())?;
    if idle {
        out.flush()?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(33) {
            if woken.recv_timeout(Duration::from_millis(500)).is_ok() {
                session.poll();
                drop(session.take_dropped());
            }
        }
        writeln!(
            out,
            "after 33 s on the last one: stored {} bytes, {}, {}",
            session.stored_bytes(),
            memory(),
            private()
        )?;
    }
    Ok(())
}

/// What this process has for itself. The working set also counts the codecs' code, which Windows shares.
fn private() -> String {
    bex_platform::process::memory().map_or("-".into(), |m| {
        format!("private {:.1} MB", m.committed as f64 / f64::from(1 << 20))
    })
}

/// What the longest call of the main thread was made of.
#[derive(Default)]
struct Slowest {
    at: usize,
    parts: [Duration; 3],
}

impl Slowest {
    /// What a window does when it is woken.
    fn poll(
        &mut self,
        at: usize,
        session: &mut Session<std::sync::Arc<Bitmap>>,
        px: (u16, u16),
    ) -> Duration {
        let start = Instant::now();
        session.poll();
        let taken = start.elapsed();
        drop(session.take_dropped());
        let freed = start.elapsed();
        look_lines(session, px);
        let all = start.elapsed();
        if all > self.parts.iter().sum() {
            let parts = [taken, freed - taken, all - freed];
            *self = Self { at, parts };
        }
        all
    }
}

/// Asks for what a pane would show of a document.
fn look_lines(session: &mut Session<std::sync::Arc<Bitmap>>, px: (u16, u16)) {
    match session.view().preview {
        Some(Preview::Text(_)) => session.show_lines(0..60),
        Some(Preview::Table(_)) => session.show_rows(0, 0..60),
        Some(Preview::Pages(_)) => session.show_pages(0..1, px),
        _ => {}
    }
}
