//! Ctrl+C. Every loop of the kit asks here, so that a stop goes through the same cleaning up as the end of a run.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use crate::Fail;

static STOP: AtomicBool = AtomicBool::new(false);
static CLEANING: AtomicBool = AtomicBool::new(false);
static CLEAN: AtomicBool = AtomicBool::new(false);

/// Somebody wants to stop.
#[cfg(windows)]
pub fn ask() {
    STOP.store(true, SeqCst);
}

pub fn asked() -> bool {
    STOP.load(SeqCst)
}

/// From now on only cleaning up is left, which nobody can stop.
#[cfg(windows)]
pub fn cleaning() {
    CLEANING.store(true, SeqCst);
}

/// Does something that a stop must not cut short, such as waiting for a program that was told to close.
#[cfg(windows)]
pub fn anyway<T>(work: impl FnOnce() -> T) -> T {
    let before = CLEANING.swap(true, SeqCst);
    let result = work();
    CLEANING.store(before, SeqCst);
    result
}

/// Everything is cleaned up. The process may go.
#[cfg(windows)]
pub fn cleaned() {
    CLEAN.store(true, SeqCst);
}

#[cfg(windows)]
pub fn is_clean() -> bool {
    CLEAN.load(SeqCst)
}

pub fn check() -> Result<(), Fail> {
    if asked() && !CLEANING.load(SeqCst) {
        Err(Fail::stopped())
    } else {
        Ok(())
    }
}
