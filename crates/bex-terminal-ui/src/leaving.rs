//! The end of a shell, after its tab is gone.
//!
//! A session tidies up when it closes. Command Prompt in a folder on a server has a drive letter for it, and somebody has
//! to give the letter back. That takes a moment, and Bex may be ending.

use std::{
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

use bex_core::worker::Worker;
use bex_term::Session;

/// A shell that doesn't end by then is left to Windows.
const LONGEST: Duration = Duration::from_secs(10);

static LEAVING: Mutex<usize> = Mutex::new(0);
static LEFT: Condvar = Condvar::new();

/// Counts one shell, also when the thread that waits for it cannot start.
struct Leaving;

impl Leaving {
    fn new() -> Self {
        *LEAVING.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Self
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        *LEAVING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        LEFT.notify_all();
    }
}

/// Waits for a closed session on a thread, and gives its memory back there.
pub(crate) fn let_go(session: Arc<Session>) {
    let leaving = Leaving::new();
    Worker::new("bex-term-end").post(move || {
        session.wait_closed(LONGEST);
        drop(session);
        drop(leaving);
    });
}

/// Blocks until the shells of closed tabs are gone, or a time has passed. For the end of Bex, when no window is left that
/// could freeze. Without a terminal it returns at once.
pub fn wait_for_shells(longest: Duration) {
    let until = Instant::now() + longest;
    let mut leaving = LEAVING.lock().unwrap_or_else(PoisonError::into_inner);
    while *leaving > 0 {
        let Some(rest) = until.checked_duration_since(Instant::now()) else {
            log::warn!("{leaving} shells have not ended yet");
            return;
        };
        leaving = LEFT
            .wait_timeout(leaving, rest)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}
