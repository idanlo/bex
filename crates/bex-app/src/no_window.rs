//! What the person is told when Bex ends before it has shown a window. Nothing would happen after the double-click
//! otherwise.
//!
//! It is a message box of Windows and needs nothing of GPUI. It comes only while no window has been seen, and not where
//! nobody could press its button: see [`can_ask`].

use std::{
    cell::RefCell,
    ffi::OsStr,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::channel,
    },
    thread,
    time::Duration,
};

use bex_platform::process;
use bex_settings::{DataFolder, logger};
use parking_lot::Mutex;

/// `1`: no message box, for scripts and tests. The log and the exit code say it all the same.
const NO_BOX: &str = "BEX_NO_BOX";

/// What Bex ends with when no window came.
const FAILED: i32 = 1;

/// The person sees a window, or has been told that none comes.
static SETTLED: AtomicBool = AtomicBool::new(false);
static LOG: OnceLock<PathBuf> = OnceLock::new();
/// What the last panic said.
static PANIC: Mutex<String> = Mutex::new(String::new());

/// Why no window came, for the end of `main`. Until then the pipe for other starts is still being served, which a box in
/// the middle of GPUI's messages would disturb.
#[derive(Clone, Default)]
pub struct Failure(Rc<RefCell<Option<String>>>);

impl Failure {
    pub fn set(&self, error: &anyhow::Error) {
        self.0.replace(Some(reason(error)));
    }

    /// Says it and ends the process, if there is something to say.
    pub fn end(&self) {
        if let Some(reason) = self.0.take() {
            end(&reason);
        }
    }
}

/// Runs Bex. Until [`a_window_is_here`], a panic that nobody catches and a crash of any thread are told too. Call it
/// before the log is started: the log then writes the panic down first.
pub fn watch(folder: &DataFolder, run: impl FnOnce()) {
    LOG.set(folder.logs().join("bex.log")).ok();
    let before = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        before(info);
        let text = info.payload_as_str().unwrap_or("it stopped by itself");
        if !ends_at_once(text) {
            text.clone_into(&mut PANIC.lock());
        } else if !SETTLED.load(Relaxed) {
            // Most of the start runs in a procedure that Windows calls. No panic gets out of one: Rust ends the process.
            let first = PANIC.lock().clone();
            end(if first.is_empty() { text } else { &first });
        }
    }));
    process::on_crash(Some(tell));
    if let Err(panic) = panic::catch_unwind(AssertUnwindSafe(run)) {
        if !SETTLED.load(Relaxed) {
            let first = PANIC.lock().clone();
            end(&first);
        }
        panic::resume_unwind(panic);
    }
}

/// Whether this is what Rust itself says, right before it ends the process, when a panic comes to where it can't go on:
/// "panic in a function that cannot unwind" or "panic in a destructor during cleanup".
fn ends_at_once(panic: &str) -> bool {
    panic.starts_with("panic in a ")
}

/// Whatever happens from here on, no box comes.
pub fn a_window_is_here() {
    if !SETTLED.swap(true, Relaxed) {
        process::on_crash(None);
    }
}

/// Says why there is no window, waits until that has been read, and ends the process.
pub fn end(reason: &str) -> ! {
    tell(reason.to_owned());
    std::process::exit(FAILED)
}

/// The reason in one line, as Windows gave it. What was being done is in the log.
pub fn reason(error: &anyhow::Error) -> String {
    error.root_cause().to_string()
}

/// Shows the box, once in the life of a process.
fn tell(reason: String) {
    if SETTLED.swap(true, Relaxed) {
        return;
    }
    let (begin, begun) = channel();
    // On a thread of its own: on this one Windows would call the windows of GPUI, which is in the middle of something.
    let telling = thread::Builder::new()
        .name("bex-no-window".into())
        .spawn(move || {
            begin.send(()).ok();
            log::error!("no window: {reason}");
            logger::flush();
            // The box would open behind it.
            crate::early_window::close();
            if !can_ask() {
                return;
            }
            let exe = std::env::current_exe().unwrap_or_default();
            let log = LOG.get().filter(|log| log.is_file());
            process::show_box("Bex", &text(&exe, &reason, log.map(PathBuf::as_path)));
        });
    // After a crash while a library was being loaded no thread can start any more. Bex then ends as it did before.
    if let Ok(telling) = telling
        && begun.recv_timeout(Duration::from_secs(5)).is_ok()
    {
        telling.join().ok();
    }
}

/// Whether somebody is there to press "OK".
fn can_ask() -> bool {
    let off = std::env::var_os(NO_BOX).is_some_and(|value| !value.is_empty() && value != "0");
    !off && process::has_desktop()
}

/// The longest path that Windows starts a window from, in UTF-16 units.
const LONGEST: usize = 259;

fn text(exe: &Path, reason: &str, log: Option<&Path>) -> String {
    let path = exe.to_string_lossy();
    if path.trim_start_matches(r"\\?\").encode_utf16().count() > LONGEST {
        let name = exe.file_name().unwrap_or(OsStr::new("bex.exe"));
        let name = name.to_string_lossy();
        return format!(
            "Bex can't open its window, because {name} is in a folder whose path is too long.\n\n\
             Move {name} to a folder with a shorter path, for example C:\\Tools, and start it there."
        );
    }
    let reason = one_line(reason);
    let log = log.map_or(String::new(), |log| {
        format!("\n\nThe log is in {}", log.display())
    });
    format!(
        "Bex couldn't open its window. The reason: {reason}\n\n\
         Start Bex again. If this comes back, restart the PC. If that doesn't help, press Ctrl+C here to copy this \
         message, and send it to whoever looks after your PC.{log}"
    )
}

/// A reason that fits into a message box, whatever is in it.
fn one_line(reason: &str) -> String {
    const MOST: usize = 300;
    let line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    /// A path on the Mac has no `\`, so the whole of it is the name there.
    fn exe(length: usize) -> PathBuf {
        let end = "/bex.exe";
        PathBuf::from("l".repeat(length - end.len()) + end)
    }

    #[test]
    fn a_path_that_is_too_long_is_the_reason() {
        let long = text(&exe(260), "anything", None);
        assert_eq!(
            long,
            "Bex can't open its window, because bex.exe is in a folder whose path is too long.\n\n\
             Move bex.exe to a folder with a shorter path, for example C:\\Tools, and start it there."
        );
        assert!(text(&exe(259), "anything", None).contains("The reason: anything"));
    }

    #[test]
    fn any_other_reason_is_given_in_one_line() {
        let error = Err::<(), _>(anyhow::anyhow!("Access is\r\ndenied. (0x80070005)"))
            .context("making the window")
            .unwrap_err();
        let log = Path::new("logs/bex.log");
        let text = text(&exe(20), &reason(&error), Some(log));
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("Bex couldn't open its window. The reason: Access is denied. (0x80070005)")
        );
        assert_eq!(lines.last(), Some("The log is in logs/bex.log"));
        assert_eq!(one_line(&"ä".repeat(1000)).chars().count(), 301);
    }
}
