//! This process: how Windows treats it, how old it is, how much memory it uses.

use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// Sets up the process. Call it first in `main`, before a file is touched.
///
/// On Windows it stops "insert a disk" boxes from empty card readers, and lets us see files that are only in the cloud
/// as such, so that they aren't downloaded by accident. Does nothing elsewhere.
pub fn init() {
    #[cfg(windows)]
    crate::win::process::init();
}

/// Gives Bex its own icon on the taskbar when the File Explorer button there started it, which it does while Win+E opens Bex
/// ([`crate::win_e`]). Call it before the first window.
///
/// Windows puts the windows of a program below the button that started it. That was File Explorer's, and the next press of
/// it then only showed the windows that were there. Does nothing after any other start.
pub fn leave_file_explorer_button() {
    #[cfg(windows)]
    crate::win::process::leave_file_explorer_button();
}

/// Lets a program with windows write to the console it was started from. Does nothing when it was given an output already.
pub fn write_to_console_of_parent() {
    #[cfg(windows)]
    crate::win::process::write_to_console_of_parent();
}

/// Until when work that the first window can do without waits at the most.
static HELD: Mutex<Option<Instant>> = Mutex::new(None);
static LET_GO: Condvar = Condvar::new();

/// From now on, icons and the names of network drives wait until [`first_frame_is_here`], but not longer than `at_most`.
/// Call it in `main` of a program with a window.
///
/// Both load many libraries of Windows. After the PC was started those are read from the disk, and the main thread, which
/// has libraries of its own to load for the first window, would wait for that.
pub fn hold_until_first_frame(at_most: Duration) {
    *HELD.lock() = Some(Instant::now() + at_most);
}

/// Lets go what waits since [`hold_until_first_frame`]. On the main thread.
pub fn first_frame_is_here() {
    *HELD.lock() = None;
    LET_GO.notify_all();
    #[cfg(windows)]
    crate::win::process::leave_front();
}

/// Blocks while a first window is being made. Never call it on the main thread.
pub fn wait_for_first_frame() {
    let mut held = HELD.lock();
    while let Some(until) = *held {
        if LET_GO.wait_until(&mut held, until).timed_out() {
            *held = None;
        }
    }
}

/// The argument of a Bex that takes over from one that ends, before the id of that process.
const RESTARTED: &str = "--restarted=";

/// Starts the `bex.exe` that is there now, for the same person and with the same environment. It waits until this process
/// has ended. Blocks until the new one is the program in front instead of this one, a second at most. Close the windows
/// after that: with nobody in front in between, Windows gives the place to another program, and the new window opens
/// behind that.
pub fn start_again() -> std::io::Result<()> {
    let started = std::process::Command::new(std::env::current_exe()?)
        .arg(format!("{RESTARTED}{}", std::process::id()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    #[cfg(windows)]
    crate::win::process::hand_on_front(started.id());
    #[cfg(not(windows))]
    drop(started);
    Ok(())
}

/// Whom this process takes over from, if [`start_again`] has started it.
pub fn takes_over_from() -> Option<u32> {
    let first = std::env::args_os().nth(1)?;
    first.to_str()?.strip_prefix(RESTARTED)?.parse().ok()
}

/// The new one's part of [`start_again`]: takes the place in front from that process while its windows are still there.
/// Call it on the main thread and before [`wait_for_end`]. It lasts until [`first_frame_is_here`].
pub fn take_front_from(id: u32) {
    #[cfg(windows)]
    crate::win::process::take_front_from(id);
    #[cfg(not(windows))]
    let _ = id;
}

/// Waits until the process with this id has ended, but not longer than `patience`. Returns at once when there is none.
pub fn wait_for_end(id: u32, patience: Duration) {
    #[cfg(windows)]
    crate::win::process::wait_for_end(id, patience);
    #[cfg(not(windows))]
    let _ = (id, patience);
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

/// Whether the desktop that the windows of this process are on is one that somebody can see. Not for a service, a task
/// that runs while nobody is signed in, or a sign-in over SSH: a box would wait there for ever.
pub fn has_desktop() -> bool {
    #[cfg(windows)]
    return crate::win::process::has_desktop();
    #[cfg(not(windows))]
    false
}

/// Shows a message of Windows' own, with an "OK", and waits until it is closed. For when there is no window to say it in.
/// Elsewhere it does nothing.
///
/// Call it on a thread of its own: Windows sends the messages of the other windows of the calling thread while it is open.
pub fn show_box(title: &str, text: &str) {
    #[cfg(windows)]
    crate::win::process::show_box(title, text);
    #[cfg(not(windows))]
    let _ = (title, text);
}

/// Has `tell` called when this process crashes, which no `catch_unwind` sees: the driver of a graphics card can do that.
/// It gets one line about it, such as "it crashed in igd10iumd64.dll (0xC0000005)", on the thread that crashed, and
/// Windows ends the process when it returns. `None` takes the last one away.
pub fn on_crash(tell: Option<fn(String)>) {
    #[cfg(windows)]
    crate::win::process::on_crash(tell);
    #[cfg(not(windows))]
    let _ = tell;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, since there is one first frame for all threads.
    #[test]
    fn work_waits_for_the_first_frame() {
        const LONG: Duration = Duration::from_secs(60);
        let start = Instant::now();
        wait_for_first_frame(); // a program that never asked for it

        hold_until_first_frame(LONG);
        std::thread::scope(|scope| {
            let waits = [(); 2].map(|()| scope.spawn(wait_for_first_frame));
            std::thread::sleep(Duration::from_millis(50));
            assert!(waits.iter().all(|wait| !wait.is_finished()));
            first_frame_is_here();
        });
        wait_for_first_frame();
        assert!(start.elapsed() < LONG);

        // No frame comes. After the first who has waited, nobody waits any more.
        let limit = Duration::from_millis(20);
        let start = Instant::now();
        hold_until_first_frame(limit);
        wait_for_first_frame();
        assert!(start.elapsed() >= limit);
        assert!(HELD.lock().is_none());
    }
}
