//! The named pipe behind [`crate::instance`] (windows-shell.md, section 14).

use std::{
    fs::File,
    hash::{DefaultHasher, Hash as _, Hasher as _},
    io::{Read as _, Write as _},
    os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
        },
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_NONE, FlushFileBuffers,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
                GetNamedPipeServerProcessId, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_MESSAGE, PIPE_WAIT, PeekNamedPipe, SetNamedPipeHandleState,
                WaitNamedPipeW,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken},
        },
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    },
    core::HSTRING,
};

use crate::instance::{Done, Instance, done, listener};

/// The longest message. Paths on a command line are shorter than this, and a stranger must not fill the memory.
const LONGEST: u32 = 64 << 10;
const TAKEN: u8 = 1;

/// `GENERIC_READ | GENERIC_WRITE`.
const READ_WRITE: u32 = 0xC000_0000;

pub struct Pipe(OwnedHandle);

pub fn claim(key: &str, message: &[u8], patience: Duration) -> Instance {
    let name = name(key);
    // SAFETY: the name lives as long as the call, and nothing else is pointed to.
    let pipe = unsafe {
        CreateNamedPipeW(
            &name,
            // The first one gets the name; for everybody after it this fails. That is what decides.
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64,
            LONGEST,
            0,
            None,
        )
    };
    if pipe != INVALID_HANDLE_VALUE {
        // SAFETY: it was just made, and only this owns it.
        return Instance::First(listener(Pipe(unsafe {
            OwnedHandle::from_raw_handle(pipe.0)
        })));
    }
    match forward(&name, message, patience) {
        Ok(true) => Instance::Forwarded,
        Ok(false) => {
            log::warn!("another Bex runs but does not answer");
            Instance::Alone
        }
        Err(error) => {
            log::warn!("another Bex runs but cannot be reached: {error}");
            Instance::Alone
        }
    }
}

/// Sends the message and waits until a window is there.
fn forward(name: &HSTRING, message: &[u8], patience: Duration) -> windows::core::Result<bool> {
    let until = Instant::now() + patience;
    let mut pipe = loop {
        // SAFETY: as above. The server may learn who we are, but not act in our name.
        let opened = unsafe {
            CreateFileW(
                name,
                READ_WRITE,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
        };
        match opened {
            // SAFETY: it was just opened, and only this owns it.
            Ok(handle) => break unsafe { File::from_raw_handle(handle.0) },
            Err(error) if error.code() == ERROR_PIPE_BUSY.to_hresult() => {
                if Instant::now() >= until {
                    return Ok(false);
                }
                // SAFETY: the name lives as long as the call. It fails when the time is over, and then the loop ends.
                unsafe { _ = WaitNamedPipeW(name, 200) };
            }
            Err(error) => return Err(error),
        }
    };
    let handle = HANDLE(pipe.as_raw_handle());
    let mut server = 0;
    // SAFETY: the handle is open and the number belongs to this function.
    unsafe {
        SetNamedPipeHandleState(handle, Some(&PIPE_READMODE_MESSAGE), None, None)?;
        GetNamedPipeServerProcessId(handle, &mut server)?;
        // The person started this process just now, so it may come to the front. It hands that on.
        if let Err(error) = AllowSetForegroundWindow(server) {
            log::debug!("the other window may stay behind: {error}");
        }
    }
    let message = &message[..message.len().min(LONGEST as usize)];
    pipe.write_all(message)?;
    // Reading would wait for as long as the other one hangs.
    while Instant::now() < until {
        let mut waiting = 0;
        // SAFETY: the handle is open and the number belongs to this function.
        unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut waiting), None)? };
        if waiting > 0 {
            let mut answer = [0];
            pipe.read_exact(&mut answer)?;
            return Ok(answer[0] == TAKEN);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(false)
}

impl Pipe {
    pub fn serve(self, mut on_message: impl FnMut(Vec<u8>, Done) + Send + 'static) {
        let thread = thread::Builder::new().name("bex-instance".into());
        let started = thread.spawn(move || {
            // A stranger that opens the pipe and says nothing would block this thread, and no more than this thread.
            let mut pipe = File::from(self.0);
            loop {
                let handle = HANDLE(pipe.as_raw_handle());
                // SAFETY: the handle is open as long as `pipe`.
                let connected = unsafe { ConnectNamedPipe(handle, None) };
                match connected {
                    Err(error) if error.code() != ERROR_PIPE_CONNECTED.to_hresult() => {
                        // Somebody came and went.
                        log::debug!("nobody at the pipe: {error}");
                        thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let mut message = vec![0; LONGEST as usize];
                        if let Ok(length) = pipe.read(&mut message) {
                            message.truncate(length);
                            let (done, waiting) = done();
                            on_message(message, done);
                            if waiting.recv_timeout(crate::instance::PATIENCE).is_ok()
                                && pipe.write_all(&[TAKEN]).is_ok()
                            {
                                // SAFETY: as above. Waits until the answer was read, or the other one is gone.
                                unsafe { _ = FlushFileBuffers(handle) };
                            }
                        }
                    }
                }
                // SAFETY: as above.
                unsafe { _ = DisconnectNamedPipe(handle) };
            }
        });
        if let Err(error) = started {
            log::error!("a second start of Bex will open its own window: {error}");
        }
    }
}

fn name(key: &str) -> HSTRING {
    let mut session = 0;
    // SAFETY: the number belongs to this function.
    unsafe { _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    // `DefaultHasher::new` gives the same in every process of the same build.
    let mut hasher = DefaultHasher::new();
    key.to_lowercase().hash(&mut hasher);
    let role = if is_elevated() { "admin" } else { "user" };
    let key = hasher.finish();
    HSTRING::from(format!(r"\\.\pipe\bex-{session}-{role}-{key:016x}"))
}

fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let (size, mut used) = (size_of::<TOKEN_ELEVATION>() as u32, 0);
    // SAFETY: the structures belong to this function, their size is passed along, and the token is closed.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let asked = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size,
            &mut used,
        );
        _ = CloseHandle(token);
        asked.is_ok() && elevation.TokenIsElevated != 0
    }
}
