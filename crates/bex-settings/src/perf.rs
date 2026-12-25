//! Times of important moments, on when `BEX_PERF=1`.
//!
//! ```
//! # use bex_settings::perf;
//! perf::mark("window created");
//! let navigation = perf::span("navigate");
//! // ...
//! navigation.end(); // or drop it
//! ```
//!
//! Each writes one line to the log: `perf: 132.4 ms  window created`, with the time since the process began. When it is
//! off, a call costs less than a nanosecond.

use std::{
    env,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use crate::logger::PERF;

static ON: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

/// Enough for a start and a while of use.
const MOST: usize = 2000;

/// Something that was marked.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// What.
    pub name: &'static str,
    /// When, since the process began.
    pub at: Duration,
    /// How long, for a span.
    pub took: Option<Duration>,
}

/// Turns marks on if `BEX_PERF` is `1`. Call it first in `main`.
///
/// `age` is how long ago the process was created, from `bex_platform::process::age`. Without it, time starts now.
pub fn init(age: Option<Duration>) {
    let now = Instant::now();
    let _ = START.set(age.and_then(|age| now.checked_sub(age)).unwrap_or(now));
    ON.store(
        env::var_os("BEX_PERF").is_some_and(|value| value == "1"),
        Relaxed,
    );
}

/// Whether marks are recorded.
pub fn is_on() -> bool {
    ON.load(Relaxed)
}

/// Records that something has happened.
pub fn mark(name: &'static str) {
    if is_on() {
        add(name, None);
    }
}

/// The two steps of a start that GPUI only tells the log about: it has no marks of its own.
pub(crate) fn mark_graphics(said: &std::fmt::Arguments) {
    let said = said.to_string();
    if said.starts_with("Using GPU") {
        mark("gpui: DXGI factory and adapter");
    } else if said.starts_with("Created device") {
        mark("gpui: Direct3D device");
    }
}

/// Starts to measure something.
pub fn span(name: &'static str) -> Span {
    Span {
        name,
        start: is_on().then(Instant::now),
    }
}

/// Everything recorded so far, for tests and for a page that shows it.
pub fn marks() -> Vec<Mark> {
    MARKS.lock().clone()
}

/// Something that is being measured. Recorded when dropped.
#[must_use = "measures until it is dropped"]
pub struct Span {
    name: &'static str,
    start: Option<Instant>,
}

impl Span {
    /// Ends it here.
    pub fn end(self) {}
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            add(self.name, Some(start.elapsed()));
        }
    }
}

fn add(name: &'static str, took: Option<Duration>) {
    let at = START.get_or_init(Instant::now).elapsed();
    let ms = |time: Duration| time.as_secs_f64() * 1000.0;
    match took {
        Some(took) => log::info!(target: PERF, "{:.1} ms  {name} took {:.2} ms", ms(at), ms(took)),
        None => log::info!(target: PERF, "{:.1} ms  {name}", ms(at)),
    }
    let mut marks = MARKS.lock();
    if marks.len() < MOST {
        marks.push(Mark { name, at, took });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_spans() {
        mark("before it is on");
        init(Some(Duration::from_secs(1)));
        ON.store(true, Relaxed);
        mark("a");
        let b = span("b");
        std::thread::sleep(Duration::from_millis(5));
        b.end();
        mark_graphics(&format_args!("Using GPU: a card"));
        mark_graphics(&format_args!(
            "Created device with Direct3D 11.1 feature level."
        ));
        mark_graphics(&format_args!("something else"));
        ON.store(false, Relaxed);
        mark("after");
        let all = marks();
        let names: Vec<_> = all.iter().map(|m| m.name).collect();
        let graphics = ["gpui: DXGI factory and adapter", "gpui: Direct3D device"];
        assert_eq!(names, ["a", "b", graphics[0], graphics[1]]);
        assert!(all[0].at >= Duration::from_secs(1) && all[1].at > all[0].at);
        assert!(all[1].took.unwrap() >= Duration::from_millis(5));
    }
}
