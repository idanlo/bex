//! Windows' own decoders. The only `unsafe` code of this crate.

pub mod fonts;
pub mod media;
pub mod player;
pub mod stream;
pub mod time;
pub mod wic;

use std::sync::OnceLock;

use windows::Win32::System::{
    Com::CoIncrementMTAUsage,
    Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, SetThreadPriorityBoost,
        THREAD_PRIORITY_LOWEST,
    },
};

/// Makes COM usable on every thread that has not chosen otherwise, for as long as Bex runs. Quick after the first call.
///
/// The preview workers come and go. If each joined the multithreaded apartment and left it, the last one to leave would
/// take the apartment and every object in it down, and the picture factory would have to be made again each time.
fn com() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        // SAFETY: no arguments. The cookie, which would end this, is let go on purpose.
        if let Err(e) = unsafe { CoIncrementMTAUsage() } {
            log::error!("COM is not available for previews: {e}");
        }
    });
}

/// Keeps the calling thread from pushing the main thread aside.
///
/// Windows lifts a thread that is woken above the others for a moment. A worker that the main thread has just given a
/// job would then take its processor, and the window would wait until the file is open: in a VM with four processors,
/// 0.3 ms at each step of a held arrow key and up to 12 ms, instead of 0.05 ms.
pub fn no_boost() {
    // SAFETY: a handle that always means this thread.
    if let Err(e) = unsafe { SetThreadPriorityBoost(GetCurrentThread(), true) } {
        log::debug!("can't turn the boost off: {e}");
    }
}

/// Puts the calling thread behind the ones that somebody waits for.
///
/// Not Windows' background mode, which also slows down reading: the next picture would then come too late to be of use.
pub fn lower_priority() {
    // SAFETY: a handle that always means this thread.
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) } {
        log::debug!("can't lower the priority: {e}");
    }
}

/// Whether the calling thread is behind the others. Those that it starts are not, unless they are told.
pub fn has_low_priority() -> bool {
    // SAFETY: a handle that always means this thread.
    unsafe { GetThreadPriority(GetCurrentThread()) == THREAD_PRIORITY_LOWEST.0 }
}
