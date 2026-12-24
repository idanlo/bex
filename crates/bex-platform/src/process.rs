//! This process: how Windows treats it, how old it is, how much memory it uses.

use std::time::Duration;

/// Sets up the process. Call it first in `main`, before a file is touched.
///
/// On Windows it stops "insert a disk" boxes from empty card readers, and lets us see files that are only in the cloud
/// as such, so that they aren't downloaded by accident. Does nothing elsewhere.
pub fn init() {
    #[cfg(windows)]
    crate::win::process::init();
}

/// Time since the process was created, before any of our code ran. `None` where that isn't known.
pub fn age() -> Option<Duration> {
    #[cfg(windows)]
    return crate::win::process::age();
    #[cfg(not(windows))]
    None
}

/// The CPU time that all threads have used so far, for measuring. `None` where that isn't known.
pub fn cpu_time() -> Option<Duration> {
    #[cfg(windows)]
    return crate::win::process::cpu_time();
    #[cfg(not(windows))]
    None
}

/// Memory in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    /// In use right now, as Task Manager's "Working set".
    pub working_set: u64,
    /// The most that was in use at once.
    pub peak_working_set: u64,
    /// Allocated, whether in memory or not.
    pub committed: u64,
}

/// The memory of this process. `None` where that isn't known.
pub fn memory() -> Option<Memory> {
    #[cfg(windows)]
    return crate::win::process::memory();
    #[cfg(not(windows))]
    None
}

/// Lets a window of this process come up in front of the others, which Windows only allows a program that the person has
/// just used. For tools that are started from a command line; Bex gets that right by being clicked.
///
/// It taps the Alt key, so it changes what the person is typing.
pub fn allow_to_front() {
    #[cfg(windows)]
    crate::win::process::allow_to_front();
}

/// Makes the calling thread give way to all threads with normal priority, for as long as it lives. For work that would
/// otherwise take every core, such as reading a whole drive, while the window should stay quick. It takes a little
/// longer when other programs are busy too. Does nothing elsewhere than on Windows.
pub fn give_way() {
    #[cfg(windows)]
    crate::win::process::give_way();
}
