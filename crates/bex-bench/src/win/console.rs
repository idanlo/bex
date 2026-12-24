//! The black window. In the console of Windows 10 a click on its text starts to select text ("Quick Edit"), and until
//! somebody presses a key every line that a program wants to print waits, and the program with it. Ctrl+C then only
//! copies. So Quick Edit is off while the kit runs. Windows Terminal, which Windows 11 opens instead, takes no notice.

use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        },
        System::Console::{
            CONSOLE_MODE, ENABLE_AUTO_POSITION, ENABLE_EXTENDED_FLAGS, ENABLE_INSERT_MODE,
            ENABLE_PROCESSED_INPUT, ENABLE_QUICK_EDIT_MODE, FlushConsoleInputBuffer,
            GetConsoleMode, SetConsoleMode, SetConsoleTitleW,
        },
    },
    core::{HSTRING, w},
};

/// The title of the black window, which is on the taskbar as well.
pub fn title(text: &str) {
    // SAFETY: a text that ends with a zero.
    let _ = unsafe { SetConsoleTitleW(&HSTRING::from(text)) };
}

/// A console that a click does not stop. Dropping it puts the console back as it was.
pub struct Steady {
    input: HANDLE,
    was: CONSOLE_MODE,
}

impl Steady {
    /// Nothing when there is no console, or when it does not say how it is set: then nothing is changed either.
    pub fn new() -> Option<Self> {
        // The console itself and not the standard input, which can be a file.
        // SAFETY: a text that ends with a zero, a number that outlives the call, and a handle of our own.
        unsafe {
            let input = CreateFileW(
                w!("CONIN$"),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
            .ok()?;
            let mut was = CONSOLE_MODE(0);
            if GetConsoleMode(input, &mut was).is_err() {
                let _ = CloseHandle(input);
                return None;
            }
            // Everything else stays as it was read, above all the flag by which Ctrl+C stops a program.
            let steady = Self { input, was };
            let _ = SetConsoleMode(input, without_quick_edit(was));
            Some(steady)
        }
    }
}

impl Drop for Steady {
    fn drop(&mut self) {
        // SAFETY: our own handle, closed once.
        unsafe {
            // Keys that were pressed during the run are no answer to a question at its end.
            let _ = FlushConsoleInputBuffer(self.input);
            if !self.was.contains(ENABLE_EXTENDED_FLAGS) {
                // The console did not say whether Quick Edit was on. Windows ships with it on.
                let usual = ENABLE_QUICK_EDIT_MODE | ENABLE_INSERT_MODE | ENABLE_AUTO_POSITION;
                let _ = SetConsoleMode(self.input, self.was | ENABLE_EXTENDED_FLAGS | usual);
            }
            let _ = SetConsoleMode(self.input, self.was);
            let _ = CloseHandle(self.input);
        }
    }
}

fn without_quick_edit(was: CONSOLE_MODE) -> CONSOLE_MODE {
    let mut mode = was | ENABLE_EXTENDED_FLAGS | ENABLE_PROCESSED_INPUT;
    if !was.contains(ENABLE_EXTENDED_FLAGS) {
        // Unless they are asked for, these two would go off with it.
        mode |= ENABLE_INSERT_MODE | ENABLE_AUTO_POSITION;
    }
    mode & !ENABLE_QUICK_EDIT_MODE
}
