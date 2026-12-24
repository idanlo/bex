//! A shell in a pseudoconsole.
//!
//! This is our own and not `alacritty_terminal::tty`, which leaves four or five handles open for each terminal, ends
//! with a panic when Windows refuses something, and can only add to Bex's own environment. That one is as old as the
//! process, and Bex runs for days.

use std::{
    fs::File,
    io::{Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::error::{Error, ErrorKind, Result};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Console::{
                COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
                SetConsoleCtrlHandler,
            },
            Pipes::CreatePipe,
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW,
                DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
                INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, STARTUPINFOW, SetEvent, TerminateProcess,
                UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::{environment, error, shells::find_program, wide};
use crate::{
    emulator::Size,
    pty::{Alarm, Console, Pty, Woken},
    shells::{Argument, Start, quote_argument},
};

/// Room in the pipes. With the default of 4 KB the console waits for us after every few lines. With more, Ctrl+C
/// would seem to do nothing until all that was on its way has been shown.
const PIPE: u32 = 64 << 10;

/// How long the shell may take to end after its console has. Windows ends it by itself after about 5 seconds.
const PATIENCE: Duration = Duration::from_secs(8);

pub fn start(what: &Start, size: Size) -> Result<Pty> {
    let environment = environment::Environment::of_the_person(what);
    let program = find_program(&environment.expand(&what.program), &environment)
        .ok_or(Error::new(ErrorKind::NotFound))?;
    let mut line = String::new();
    // Always in quotes: `C:\Program Files\…` would otherwise first be tried as `C:\Program.exe`.
    line.push('"');
    line.push_str(&program);
    line.push('"');
    for argument in &what.arguments {
        line.push(' ');
        match argument {
            Argument::Exact(text) => quote_argument(text, &mut line),
            Argument::Written(text) => line.push_str(text),
        }
    }
    let block = environment.block();

    let ((input_end, input), (output, output_end)) = (pipe()?, pipe()?);
    let console = PseudoConsole::new(size, &input_end, &output_end)?;
    let home = || environment.get("USERPROFILE").map(|home| wide(&home));
    // Programs can't start in a folder with a long path or an odd name. Better a terminal at home than none.
    let folder = what
        .folder
        .as_ref()
        .filter(|folder| folder.works_without_prefix())
        .map(|folder| folder.to_shell());
    let (process, id) = match spawn(&line, &block, folder.or_else(home), &console) {
        // ERROR_DIRECTORY, and what a share says that is gone.
        Err(e) if what.folder.is_some() && matches!(e.code(), Some(267 | 3 | 53 | 67 | 5)) => {
            log::warn!("can't start a shell in its folder, so it starts at home: {e}");
            spawn(&line, &block, home(), &console)?
        }
        started => started?,
    };
    // The console has its own copies. While ours are open, the output would never end.
    drop((input_end, output_end));

    // SAFETY: an unnamed event with default security; the handle is new and ours alone.
    let event = unsafe { CreateEventW(None, false, false, None) }.map_err(error)?;
    // SAFETY: as above.
    let event = Arc::new(Event(unsafe { OwnedHandle::from_raw_handle(event.0) }));
    Ok(Pty {
        input: Box::new(Pipe(input)),
        output: Box::new(Pipe(output)),
        console: Box::new(ConPty {
            console,
            process,
            event: event.clone(),
        }),
        alarm: event,
        process: id,
    })
}

/// Reading and writing end: for each direction of the console one of them stays here.
fn pipe() -> Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: both places are ours, and on success hold new handles that nobody else has.
    unsafe {
        CreatePipe(&mut read, &mut write, None, PIPE).map_err(error)?;
        Ok((
            File::from_raw_handle(read.0),
            File::from_raw_handle(write.0),
        ))
    }
}

/// The end of a pipe towards the console. That the console is gone is the end, not an error.
struct Pipe(File);

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Pipe {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.write(buffer)
    }
    /// Waits until the console has read everything.
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.sync_all() // FlushFileBuffers, which does that for pipes
    }
}

/// Closing it ends every program in the console. Before Windows 11 24H2 that waits until the output has been read.
struct PseudoConsole(HPCON);

impl PseudoConsole {
    fn new(size: Size, input: &File, output: &File) -> Result<Self> {
        let (input, output) = (
            HANDLE(input.as_raw_handle()),
            HANDLE(output.as_raw_handle()),
        );
        // SAFETY: the pipe ends are open during the call, which copies them.
        let console = unsafe { CreatePseudoConsole(coord(size), input, output, 0) };
        Ok(Self(console.map_err(error)?))
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        // SAFETY: made by `new` and closed only here.
        unsafe { ClosePseudoConsole(self.0) }
    }
}

fn coord(size: Size) -> COORD {
    COORD {
        X: size.columns as i16,
        Y: size.rows as i16,
    }
}

fn spawn(
    line: &str,
    environment: &[u16],
    folder: Option<Vec<u16>>,
    console: &PseudoConsole,
) -> Result<(OwnedHandle, u32)> {
    let mut line = wide(line);
    let folder = folder
        .as_ref()
        .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr()));
    let mut size = 0;
    // SAFETY: only asks for the size, which it does by failing.
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut memory = vec![0usize; size.div_ceil(size_of::<usize>())]; // aligned for pointers
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(memory.as_mut_ptr().cast());
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: the list lives in `memory`, which is as large as was asked for and outlives its use, as do the command
    // line, the environment block (two zeros at its end) and the folder. The console is open. On success both handles
    // are new and ours; the thread's isn't needed.
    unsafe {
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).map_err(error)?;
        let set = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(console.0.0 as *const _),
            size_of::<HPCON>(),
            None,
            None,
        );
        let info = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                // With empty handles, so that the shell doesn't write to where Bex's own output goes.
                dwFlags: STARTF_USESTDHANDLES,
                ..Default::default()
            },
            lpAttributeList: list,
        };
        // Whether programs ignore Ctrl+C is handed down, and Bex may have been started by one that does.
        let _ = SetConsoleCtrlHandler(None, false);
        let result = set.and_then(|()| {
            CreateProcessW(
                None,
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                Some(environment.as_ptr().cast()),
                folder,
                &info.StartupInfo,
                &mut started,
            )
        });
        DeleteProcThreadAttributeList(list);
        result.map_err(error)?;
        drop(OwnedHandle::from_raw_handle(started.hThread.0));
        Ok((
            OwnedHandle::from_raw_handle(started.hProcess.0),
            started.dwProcessId,
        ))
    }
}

/// Resets itself when somebody was woken by it.
struct Event(OwnedHandle);

impl Alarm for Event {
    fn ring(&self) {
        // SAFETY: the handle is open as long as `self`.
        if let Err(e) = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) } {
            log::error!("can't wake the terminal: {e}");
        }
    }
}

struct ConPty {
    console: PseudoConsole,
    process: OwnedHandle,
    event: Arc<Event>,
}

impl Console for ConPty {
    fn resize(&self, size: Size) -> Result<()> {
        // SAFETY: the console is open as long as `self`.
        unsafe { ResizePseudoConsole(self.console.0, coord(size)) }.map_err(error)
    }

    fn wait(&self, until: Option<Instant>) -> Woken {
        let process = HANDLE(self.process.as_raw_handle());
        let handles = [process, HANDLE(self.event.0.as_raw_handle())];
        let time = until.map_or(INFINITE, |until| {
            // One more, so that it isn't still a fraction early.
            let left = until.saturating_duration_since(Instant::now());
            (left.as_millis() as u32)
                .saturating_add(1)
                .min(INFINITE - 1)
        });
        // SAFETY: both handles are open as long as `self`.
        let woken = unsafe { WaitForMultipleObjects(&handles, false, time) };
        const EVENT: WAIT_EVENT = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
        match woken {
            EVENT => Woken::Rung,
            WAIT_TIMEOUT => Woken::TimeUp,
            // The process ended. If waiting itself fails, it can't be watched, which is the same to us.
            _ => {
                let mut code = 0;
                // SAFETY: the handle is open and may be asked, since we created the process.
                let asked = unsafe { GetExitCodeProcess(process, &mut code) };
                Woken::Exited(asked.map_or(-1, |()| code as i32))
            }
        }
    }

    fn close(self: Box<Self>) {
        let Self {
            console, process, ..
        } = *self;
        drop(console);
        let process = HANDLE(process.as_raw_handle());
        // SAFETY: the handle is open until the end of this function.
        unsafe {
            if WaitForSingleObject(process, PATIENCE.as_millis() as u32) == WAIT_TIMEOUT {
                log::warn!("a shell didn't end with its terminal");
                let _ = TerminateProcess(process, 1);
            }
        }
    }
}
