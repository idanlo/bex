//! A process with a terminal of its own. ConPTY on Windows; a Unix one for the tests on the Mac.

use std::{
    io::{Read, Write},
    sync::Arc,
    time::Instant,
};

use bex_core::error::Result;

use crate::{emulator::Size, shells::Start};

/// A shell that was started.
pub(crate) struct Pty {
    /// What is typed. Writing can block when nobody reads it.
    pub input: Box<dyn Write + Send>,
    /// What is shown. Ends some time after the shell has ended or [`Console::close`] was called.
    pub output: Box<dyn Read + Send>,
    pub console: Box<dyn Console>,
    /// Wakes [`Console::wait`].
    pub alarm: Arc<dyn Alarm>,
    pub process: u32,
}

/// The console the shell runs in. Belongs to one thread, which waits for things to happen.
pub(crate) trait Console: Send {
    fn resize(&self, size: Size) -> Result<()>;
    /// Until the shell ends, somebody calls [`Alarm::ring`], or the time comes.
    fn wait(&self, until: Option<Instant>) -> Woken;
    /// Ends every program in the console, and the console. Somebody has to keep reading the output meanwhile.
    fn close(self: Box<Self>);
}

pub(crate) trait Alarm: Send + Sync {
    fn ring(&self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The shell ended, with this exit code.
    Exited(i32),
    Rung,
    TimeUp,
}

/// Starts a shell. Can take long if its folder is on a server that doesn't answer.
pub(crate) fn start(what: &Start, size: Size) -> Result<Pty> {
    #[cfg(windows)]
    return crate::win::conpty::start(what, size);
    #[cfg(not(windows))]
    unix::start(what, size)
}

#[cfg(not(windows))]
mod unix {
    //! Good enough for tests: it looks every few milliseconds whether the shell has ended.

    use std::{
        fs::File,
        time::{Duration, Instant},
    };

    use alacritty_terminal::{
        event::OnResize,
        tty::{self, ChildEvent, EventedPty, Options},
    };
    use bex_core::error::{Error, ErrorKind, Result};
    use parking_lot::{Condvar, Mutex};
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    use super::*;
    use crate::shells::Argument;

    struct Terminal {
        pty: Mutex<tty::Pty>,
        bell: Arc<Bell>,
    }

    #[derive(Default)]
    struct Bell(Mutex<bool>, Condvar);

    impl Alarm for Bell {
        fn ring(&self) {
            *self.0.lock() = true;
            self.1.notify_one();
        }
    }

    /// The end of a terminal without programs is an error here, not an empty read.
    struct Output(File);

    impl Read for Output {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            Ok(self.0.read(buffer).unwrap_or(0))
        }
    }

    pub fn start(what: &Start, size: Size) -> Result<Pty> {
        let arguments = what.arguments.iter().map(|argument| match argument {
            Argument::Exact(text) | Argument::Written(text) => text.clone(),
        });
        let given = what.environment.iter();
        let options = Options {
            shell: Some(tty::Shell::new(what.program.clone(), arguments.collect())),
            working_directory: what.folder.as_ref().map(|folder| folder.to_path_buf()),
            env: given
                .filter_map(|(name, value)| Some((name.clone(), value.clone()?)))
                .collect(),
            ..Options::default()
        };
        if !std::path::Path::new(&what.program).exists() {
            return Err(Error::new(ErrorKind::NotFound));
        }
        let pty = tty::new(&options, size.window(), 0)?;
        let flags = fcntl_getfl(pty.file()).map_err(std::io::Error::from)?;
        fcntl_setfl(pty.file(), flags - OFlags::NONBLOCK).map_err(std::io::Error::from)?;
        let alarm = Arc::new(Bell::default());
        Ok(Pty {
            input: Box::new(pty.file().try_clone()?),
            output: Box::new(Output(pty.file().try_clone()?)),
            process: pty.child().id(),
            console: Box::new(Terminal {
                pty: Mutex::new(pty),
                bell: alarm.clone(),
            }),
            alarm,
        })
    }

    impl Console for Terminal {
        fn resize(&self, size: Size) -> Result<()> {
            self.pty.lock().on_resize(size.window());
            Ok(())
        }

        fn wait(&self, until: Option<Instant>) -> Woken {
            loop {
                let mut rung = self.bell.0.lock();
                if std::mem::take(&mut *rung) {
                    return Woken::Rung;
                }
                self.bell.1.wait_for(&mut rung, Duration::from_millis(5));
                drop(rung);
                if let Some(ChildEvent::Exited(status)) = self.pty.lock().next_child_event() {
                    let code = status.and_then(|status| status.code());
                    return Woken::Exited(code.unwrap_or(-1));
                }
                if until.is_some_and(|until| until <= Instant::now()) {
                    return Woken::TimeUp;
                }
            }
        }

        fn close(self: Box<Self>) {} // dropping the terminal hangs up
    }
}
