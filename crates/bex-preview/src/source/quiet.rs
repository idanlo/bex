//! Closes files that nobody has read from for a while.
//!
//! A preview reads what is on screen and then nothing for as long as somebody looks at it. The next page may be wanted,
//! so the file stays open for a moment. It doesn't stay open for ever: on a share nobody else can replace it, delete it
//! or save over it meanwhile, on any other PC.
//!
//! The thread exists only while a file is open. It sleeps until the first of them can be closed, not in steps: with
//! nothing read any more it wakes once, closes the file and ends.

use std::{
    sync::{Arc, Weak},
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

/// How long after the last read a file is closed.
///
/// Longer than the pauses of somebody who reads or scrolls on, because opening it again costs a few round trips to a
/// server. Short enough that somebody else who was refused, reads why and tries again gets through.
pub(super) const QUIET: Duration = Duration::from_secs(3);

/// Keeps a file open, and can open it again.
pub(super) trait Rests: Send + Sync {
    /// Closes the file if the last read is [`QUIET`] ago. Returns when to ask again, or `None` if nothing is open any
    /// more. Then it has to be [`watch`]ed again once something is. Must not wait for a read that is going on.
    fn rest(&self, now: Instant) -> Option<Instant>;
}

struct Watched {
    /// With the moment to ask it.
    open: Vec<(Weak<dyn Rests>, Instant)>,
    /// Whether there is a thread that will look at them.
    running: bool,
}

static WATCHED: Mutex<Watched> = Mutex::new(Watched {
    open: Vec::new(),
    running: false,
});

/// From now on this is closed when it has rested. Call it once for each time that [`rest`](Rests::rest) said `None`.
pub(super) fn watch(open: &Arc<impl Rests + 'static>) {
    let weak = Arc::downgrade(open);
    let mut watched = WATCHED.lock();
    // The thread that runs never sleeps longer than this, so it needn't be woken.
    watched.open.push((weak, Instant::now() + QUIET));
    if watched.running {
        return;
    }
    let started = thread::Builder::new()
        .name("bex-preview-rest".into())
        .stack_size(128 << 10)
        .spawn(run);
    match started {
        Ok(_) => watched.running = true,
        // The next one tries again. Until then a file stays open, which is no reason not to show it.
        Err(e) => log::error!("can't start the thread that closes previewed files: {e}"),
    }
}

fn run() {
    #[cfg(windows)]
    crate::win::no_boost();
    loop {
        let now = Instant::now();
        let due: Vec<_> = {
            let mut watched = WATCHED.lock();
            let Some(first) = watched.open.iter().map(|(_, at)| *at).min() else {
                watched.running = false;
                return;
            };
            if first > now {
                drop(watched);
                thread::sleep(first - now);
                continue;
            }
            watched.open.extract_if(.., |(_, at)| *at <= now).collect()
        };
        // Without the lock: closing a file on a server takes a while.
        for (open, _) in due {
            if let Some(next) = open.upgrade().and_then(|file| file.rest(now)) {
                WATCHED.lock().open.push((open, next));
            }
        }
    }
}
